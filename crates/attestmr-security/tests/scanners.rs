//! Scanner output parsing (recorded outputs) and the scanner runner with a fake sandbox.
#![allow(clippy::unwrap_used, clippy::expect_used)] // Panicking is how a test fails.

use std::process::Command;

use attestmr_core::config::{SandboxConfig, SecurityConfig};
use attestmr_core::Redactor;
use attestmr_sandbox::SandboxSpec;
use attestmr_security::scanners::{checkouts, commands, run, ScanInput};
use attestmr_security::{parsers, sarif, Severity};
use attestmr_testkit::FakeSandbox;

fn fixture(name: &str) -> String {
    std::fs::read_to_string(format!(
        "{}/tests/fixtures/{name}",
        env!("CARGO_MANIFEST_DIR")
    ))
    .unwrap()
}

#[test]
fn semgrep_sarif() {
    let (f, version) = sarif::import(&fixture("semgrep.sarif"), &Redactor::new()).unwrap();
    assert_eq!(version.as_deref(), Some("1.150.0"));
    assert_eq!(f.len(), 2);
    assert_eq!(
        (f[0].severity, f[0].file.as_str(), f[0].line),
        (Severity::High, "src/export.py", Some(14))
    );
    assert_eq!(f[0].cwe.as_deref(), Some("CWE-78: OS Command Injection"));
    assert_eq!(f[1].severity, Severity::Low);
    assert!(f[0].id.starts_with("SEC-") && f[0].id != f[1].id);
    // Ids are stable across runs.
    assert_eq!(
        sarif::import(&fixture("semgrep.sarif"), &Redactor::new())
            .unwrap()
            .0[0]
            .id,
        f[0].id
    );
}

#[test]
fn gitleaks_secret_never_reaches_the_finding() {
    let (f, _) = sarif::import(&fixture("gitleaks.sarif"), &Redactor::new()).unwrap();
    let all = serde_json::to_string(&f).unwrap();
    assert!(!all.contains("ghp_abcdefghij"), "{all}");
    assert_eq!(f[0].rule_id, "github-pat");
    let exported = sarif::export(&f).to_string();
    assert!(!exported.contains("ghp_abcdefghij"));
    assert!(exported.contains("\"ruleId\":\"github-pat\""));
}

#[test]
fn bandit_eslint_and_cargo_audit() {
    let r = Redactor::new();
    let b = parsers::bandit(&fixture("bandit.json"), &r).unwrap();
    assert_eq!(
        (b[0].rule_id.as_str(), b[0].severity, b[0].cwe.as_deref()),
        ("B605", Severity::High, Some("CWE-78"))
    );
    let e = parsers::eslint(&fixture("eslint.json"), &r, Some("security/")).unwrap();
    assert_eq!(
        e.iter().map(|f| f.rule_id.as_str()).collect::<Vec<_>>(),
        vec![
            "security/detect-non-literal-fs-filename",
            "security/detect-eval-with-expression"
        ]
    );
    assert_eq!(e[0].file, "src/files.ts");
    // Real output of `cargo audit --json`, trimmed.
    let a = parsers::cargo_audit(&fixture("cargo-audit.json")).unwrap();
    assert_eq!(a.len(), 2);
    assert!(a.iter().any(|f| f.rule_id == "RUSTSEC-2026-0387"
        && f.message.contains("crypto-bigint 0.5.5")
        && f.message.contains(">=0.7.6")));
}

#[test]
fn osv_reports_only_new_vulnerabilities() {
    let base = parsers::osv(&fixture("osv-base.json")).unwrap();
    let head = parsers::osv(&fixture("osv-head.json")).unwrap();
    let new = parsers::osv_new(&base, &head);
    assert_eq!(new.len(), 1);
    assert_eq!(
        (new[0].rule_id.as_str(), new[0].file.as_str()),
        ("PYSEC-2018-28", "requirements.txt")
    );
    assert!(new[0].message.contains("requests 2.19.0"));
    assert!(parsers::osv("").unwrap().is_empty());
}

#[test]
fn command_lines() {
    let mut cfg = SecurityConfig::default();
    cfg.images.insert("bandit".into(), "pg/bandit".into());
    let cmds = commands(&cfg, &["src/a.py".into(), "tests/test_a.py".into()]);
    let semgrep = &cmds.iter().find(|(t, _)| *t == "semgrep").unwrap().1;
    assert_eq!(semgrep.join(" "), "semgrep scan --metrics=off --disable-version-check --sarif --sarif-output=/work/.pg-semgrep.sarif --config=p/default src/a.py");
    let bandit = &cmds.iter().find(|(t, _)| *t == "bandit").unwrap().1;
    assert!(
        !bandit.contains(&"tests/test_a.py".to_owned()),
        "tests are not scanned by linters"
    );
    assert!(cmds
        .iter()
        .any(|(t, a)| *t == "gitleaks" && a.contains(&"--redact".to_owned())));
    assert!(
        !cmds.iter().any(|(t, _)| *t == "eslint"),
        "no eslint image configured"
    );
}

fn git(dir: &std::path::Path, args: &[&str]) {
    assert!(Command::new("git")
        .current_dir(dir)
        .args([
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@e",
            "-c",
            "core.hooksPath=/dev/null"
        ])
        .args(args)
        .status()
        .unwrap()
        .success());
}

#[tokio::test]
async fn runner_baselines_osv_and_masks_secrets() {
    let repo = tempfile::tempdir().unwrap();
    git(repo.path(), &["init", "-q", "-b", "main"]);
    std::fs::write(repo.path().join("requirements.txt"), "jinja2==3.1.2\n").unwrap();
    git(repo.path(), &["add", "-A"]);
    git(repo.path(), &["commit", "-qm", "init"]);
    git(repo.path(), &["checkout", "-qb", "work"]);
    std::fs::write(
        repo.path().join("requirements.txt"),
        "jinja2==3.1.2\nrequests==2.19.0\n",
    )
    .unwrap();
    std::fs::write(repo.path().join("settings.py"), "TOKEN = 'x'\n").unwrap();
    git(repo.path(), &["add", "-A"]);
    git(repo.path(), &["commit", "-qm", "deps"]);

    let sb = FakeSandbox::new();
    sb.on("--version", FakeSandbox::ok("tool 1.0.0"));
    sb.on(" version", FakeSandbox::ok("v8.30.0"));
    sb.on_fn("semgrep scan", |s: &SandboxSpec| {
        std::fs::write(
            s.workdir.join(".pg-semgrep.sarif"),
            fixture("semgrep.sarif"),
        )
        .unwrap();
        FakeSandbox::ok("")
    });
    sb.on_fn("gitleaks git", |s: &SandboxSpec| {
        assert!(s.command.iter().any(|a| a.starts_with("--log-opts=")
            && a.ends_with("..HEAD")
            && !a.contains("MERGE_BASE")));
        assert_eq!(s.network, attestmr_sandbox::Network::Off);
        std::fs::write(
            s.workdir.join(".pg-gitleaks.sarif"),
            fixture("gitleaks.sarif"),
        )
        .unwrap();
        FakeSandbox::ok("")
    });
    sb.on_fn("osv-scanner scan", |s: &SandboxSpec| {
        assert!(matches!(&s.network, attestmr_sandbox::Network::Registries(h) if h == &vec!["api.osv.dev".to_owned()]));
        let is_head = std::fs::read_to_string(s.workdir.join("requirements.txt")).unwrap().contains("requests");
        std::fs::write(s.workdir.join(".pg-osv.json"), fixture(if is_head { "osv-head.json" } else { "osv-base.json" })).unwrap();
        FakeSandbox::fail(1, "")
    });
    let tmp = tempfile::tempdir().unwrap();
    let (base, head, merge_base) = checkouts(repo.path(), "main", "work", tmp.path())
        .await
        .unwrap();
    let changed = vec!["requirements.txt".to_owned(), "settings.py".to_owned()];
    let result = run(
        &SecurityConfig::default(),
        &sb,
        &SandboxConfig::default(),
        &Redactor::new(),
        &ScanInput {
            head: &head,
            base: &base,
            merge_base: &merge_base,
            changed: &changed,
        },
    )
    .await
    .unwrap();
    let rules: Vec<&str> = result.findings.iter().map(|f| f.rule_id.as_str()).collect();
    assert!(
        rules.contains(&"PYSEC-2018-28") && !rules.contains(&"GHSA-h5c8-rqwp-cp95"),
        "{rules:?}"
    );
    assert!(rules.contains(&"github-pat"));
    assert!(!serde_json::to_string(&result.findings)
        .unwrap()
        .contains("ghp_abcdefghij"));
    let tools: Vec<(&str, Option<&str>)> = result
        .tools
        .iter()
        .map(|t| (t.tool.as_str(), t.version.as_deref()))
        .collect();
    assert!(
        tools.contains(&("semgrep", Some("tool 1.0.0")))
            && tools.contains(&("gitleaks", Some("v8.30.0"))),
        "{tools:?}"
    );
}
