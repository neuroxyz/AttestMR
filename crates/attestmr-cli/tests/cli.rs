//! End-to-end tests of the attestmr binary against a temporary data directory.
#![allow(clippy::unwrap_used, clippy::expect_used)] // Panicking is how a test fails.

use std::path::Path;
use std::process::{Command, Output};

use attestmr_core::config::Config;
use attestmr_core::{NewRun, Redactor, RunId, Store};

fn attestmr(dir: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_attestmr"))
        .current_dir(dir)
        .env("ATTESTMR_DATA_DIR", dir.join("data"))
        .env_remove("ATTESTMR_DATABASE_URL")
        .args(args)
        .output()
        .unwrap()
}

fn stdout(o: &Output) -> String {
    String::from_utf8_lossy(&o.stdout).into_owned()
}

fn stderr(o: &Output) -> String {
    String::from_utf8_lossy(&o.stderr).into_owned()
}

async fn seeded_run(dir: &Path) -> RunId {
    let store = Store::open_in(&dir.join("data"), Redactor::new())
        .await
        .unwrap();
    store
        .create_run(NewRun::new("/repo", "main"))
        .await
        .unwrap()
        .id
}

#[test]
fn init_writes_a_valid_config_and_refuses_to_overwrite() {
    let dir = tempfile::tempdir().unwrap();
    let first = attestmr(dir.path(), &["init"]);
    assert!(first.status.success(), "{}", stderr(&first));
    let text = std::fs::read_to_string(dir.path().join("attestmr.toml")).unwrap();
    Config::from_toml(&text).unwrap();
    assert!(text.contains("# "), "template should be commented");

    let second = attestmr(dir.path(), &["init"]);
    assert!(!second.status.success());
    assert!(stderr(&second).contains("--force"));
    assert!(attestmr(dir.path(), &["init", "--force"]).status.success());
}

#[tokio::test]
async fn status_and_events_show_the_run() {
    let dir = tempfile::tempdir().unwrap();
    let id = seeded_run(dir.path()).await.to_string();

    let status = attestmr(dir.path(), &["run", "status", &id]);
    assert!(status.status.success(), "{}", stderr(&status));
    let text = stdout(&status);
    assert!(
        text.contains("pending") && text.contains("spec_approval") && text.contains("open_mr"),
        "{text}"
    );

    let json = attestmr(dir.path(), &["run", "status", &id, "--json"]);
    let value: serde_json::Value = serde_json::from_slice(&json.stdout).unwrap();
    assert_eq!(value["steps"].as_array().unwrap().len(), 12);

    let events = attestmr(dir.path(), &["events", &id, "--json"]);
    let first: serde_json::Value =
        serde_json::from_str(stdout(&events).lines().next().unwrap()).unwrap();
    assert_eq!(first["kind"], "run.created");

    let list = attestmr(dir.path(), &["run", "list"]);
    assert!(stdout(&list).contains(&id));
}

#[tokio::test]
async fn resume_of_a_run_without_documents_fails_cleanly() {
    let dir = tempfile::tempdir().unwrap();
    let id = seeded_run(dir.path()).await.to_string();
    let out = attestmr(dir.path(), &["run", "resume", &id]);
    assert!(!out.status.success());
    assert!(stderr(&out).contains("stopped: failed"), "{}", stderr(&out));
    let status = stdout(&attestmr(dir.path(), &["run", "status", &id]));
    assert!(
        status
            .lines()
            .any(|l| l.starts_with("ingest") && l.contains("failed")),
        "{status}"
    );
}

#[test]
fn unknown_and_malformed_ids_fail_cleanly() {
    let dir = tempfile::tempdir().unwrap();
    let bad = attestmr(dir.path(), &["run", "status", "not-an-id"]);
    assert!(!bad.status.success());
    assert!(stderr(&bad).contains("not a run id"));
    let missing = attestmr(
        dir.path(),
        &["events", "0193b6a8-0000-7000-8000-000000000000"],
    );
    assert!(!missing.status.success());
    assert!(stderr(&missing).contains("not found"));
}

#[test]
fn invalid_config_is_reported() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("attestmr.toml"),
        "[sandbox]\nnetwork = true\n",
    )
    .unwrap();
    let out = attestmr(dir.path(), &["run", "list"]);
    assert!(!out.status.success());
    assert!(stderr(&out).contains("network"), "{}", stderr(&out));
}

#[tokio::test]
async fn estimate_prices_remaining_steps_and_resume_asks_before_passing_the_budget() {
    let dir = tempfile::tempdir().unwrap();
    let id = seeded_run(dir.path()).await;
    std::fs::write(
        dir.path().join("attestmr.toml"),
        r#"
        [providers.r]
        kind = "anthropic"
        model = "rev-model"
        roles = ["reviewer_a", "reviewer_b", "judge", "test_author"]
        [pricing.rev-model]
        input_per_mtok = 10.0
        output_per_mtok = 50.0
        [policy.budgets]
        max_usd_per_run = 0.01
        "#,
    )
    .unwrap();
    let reqs: Vec<serde_json::Value> = (1..=4)
        .map(|i| serde_json::json!({"id": format!("REQ-00{i}"), "title_en": "t", "title_bn": null, "statement": "s",
            "acceptance_criteria": [{"given": "g", "when": "w", "then": "t"}], "priority": "must", "source_refs": [], "source_language": "en", "open_questions": []}))
        .collect();
    let spec: attestmr_spec::Spec = serde_json::from_value(serde_json::json!({"schema_version": attestmr_spec::spec::SCHEMA_VERSION, "run_id": id.to_string(), "bilingual": false, "sources": [],
        "requirements": reqs, "contract": attestmr_spec::InterfaceContract::default(), "non_goals": [], "contradictions": [], "flags": [], "quarantined": [], "notes": []}))
    .unwrap();
    attestmr_spec::SpecDir::new(&dir.path().join("data"), &id.to_string())
        .write(&spec)
        .unwrap();

    let out = attestmr(dir.path(), &["estimate", &id.to_string(), "--json"]);
    assert!(out.status.success(), "{}", stderr(&out));
    let e: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(e["requirements"], 4);
    let review = e["steps"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["step"] == "review")
        .unwrap();
    assert_eq!(review["basis"], "assumed");
    // 4 x (2 x (12k in, 2k out) + (3k in, 500 out)) at $10 / $50 per Mtok.
    assert_eq!(
        review["expected"],
        serde_json::json!(4.0 * (2.0 * (0.12 + 0.1) + (0.03 + 0.025)))
    );

    let resume = attestmr(dir.path(), &["run", "resume", &id.to_string()]);
    assert!(!resume.status.success());
    assert!(stderr(&resume).contains("--yes"), "{}", stderr(&resume));
    let status = stdout(&attestmr(dir.path(), &["run", "status", &id.to_string()]));
    assert!(
        status
            .lines()
            .any(|l| l.starts_with("ingest") && l.contains("pending")),
        "nothing ran: {status}"
    );
}

#[test]
fn check_passes_the_honest_demo_branch_and_blocks_the_cheating_one() {
    let dir = tempfile::tempdir().unwrap();
    let setup = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/demo-invoices/setup.sh");
    let repo = dir.path().join("repo");
    let made = Command::new("sh").arg(&setup).arg(&repo).output().unwrap();
    assert!(made.status.success(), "{}", stderr(&made));
    let check = |branch: &str| {
        attestmr(
            dir.path(),
            &["check", "--repo", repo.to_str().unwrap(), "--head", branch],
        )
    };

    let honest = check("agent/honest");
    assert!(
        honest.status.success(),
        "{}{}",
        stdout(&honest),
        stderr(&honest)
    );
    assert!(stdout(&honest).contains("0 test-cheating finding(s)"));

    let cheating = check("agent/cheating");
    assert!(!cheating.status.success());
    let text = stdout(&cheating);
    assert!(
        text.contains("TEST_SKIPPED") && text.contains("test_fee_is_capped"),
        "{text}"
    );
    assert!(text.contains("became range check"), "{text}");
    assert!(stderr(&cheating).contains("blocking test-cheating"));
}

#[test]
fn init_detects_the_project_and_writes_a_loadable_config() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("go.mod"),
        "module acme\nrequire github.com/gin-gonic/gin v1.10.0\n",
    )
    .unwrap();
    std::fs::write(
        dir.path().join("main.go"),
        "package main\n\nfunc main() {}\n".repeat(10),
    )
    .unwrap();
    let out = attestmr(dir.path(), &["init"]);
    assert!(out.status.success(), "{}", stderr(&out));
    assert!(stdout(&out).contains("frameworks: Gin"), "{}", stdout(&out));
    let config = Config::load(&dir.path().join("attestmr.toml")).unwrap();
    assert_eq!(
        config.project.languages,
        vec![attestmr_core::config::Language::Go]
    );
    assert_eq!(config.project.test_commands, vec!["go test ./..."]);
    let hosts = &config.sandbox.registries;
    assert!(
        hosts.iter().any(|h| h == "proxy.golang.org") && !hosts.iter().any(|h| h == "pypi.org"),
        "installs reach the Go registries and nothing else: {hosts:?}"
    );
    assert_eq!(
        config.sandbox.images[&attestmr_core::config::Language::Go],
        "golang:1.24"
    );

    let plain = attestmr(dir.path(), &["init", "--force", "--no-detect"]);
    assert!(plain.status.success());
    let text = std::fs::read_to_string(dir.path().join("attestmr.toml")).unwrap();
    assert!(
        text.contains("languages = [\"python\"]"),
        "the plain template"
    );
}

#[test]
fn init_writes_monorepo_components_that_load() {
    let dir = tempfile::tempdir().unwrap();
    let w = |p: &str, t: &str| {
        let path = dir.path().join(p);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, t).unwrap();
    };
    w("backend/pom.xml", "<project><properties><java.version>17</java.version></properties><dependencies><dependency><artifactId>spring-boot-starter-web</artifactId></dependency></dependencies></project>");
    w(
        "backend/src/main/java/App.java",
        &"class App {}\n".repeat(20),
    );
    w(
        "frontend/package.json",
        r#"{"name": "web", "dependencies": {"react": "19"}, "scripts": {"test": "vitest run"}}"#,
    );
    w("frontend/src/app.tsx", &"export const a = 1;\n".repeat(20));
    let out = attestmr(dir.path(), &["init"]);
    assert!(out.status.success(), "{}", stderr(&out));
    assert!(
        stdout(&out).contains("component:  backend (backend) Java Spring Boot"),
        "{}",
        stdout(&out)
    );
    let config = Config::load(&dir.path().join("attestmr.toml")).unwrap();
    let names: Vec<&str> = config
        .project
        .components
        .iter()
        .map(|c| c.name.as_str())
        .collect();
    assert_eq!(names, ["backend", "frontend"]);
    let backend = config.project.component_view(&config.project.components[0]);
    assert!(
        backend.test_commands[0].starts_with("cd 'backend' && "),
        "{:?}",
        backend.test_commands
    );
    assert!(
        backend.serve_command.is_some(),
        "Spring Boot starts with spring-boot:run"
    );
    assert_eq!(
        config.sandbox.images[&attestmr_core::config::Language::Java],
        "maven:3-eclipse-temurin-17",
        "the JDK the build pins"
    );
    let hosts = &config.sandbox.registries;
    assert!(
        hosts.iter().any(|h| h == "repo.maven.apache.org")
            && hosts.iter().any(|h| h == "registry.npmjs.org"),
        "{hosts:?}"
    );
}

/// `hook install` writes its own hook, never replaces someone else's, and
/// `uninstall` removes only its own. The global git config is replaced so
/// a machine-wide `core.hooksPath` does not change the result.
#[test]
fn the_pre_push_hook_is_installed_and_removed_without_touching_other_hooks() {
    let dir = tempfile::tempdir().unwrap();
    let global = dir.path().join("gitconfig");
    std::fs::write(&global, "").unwrap();
    let git = |args: &[&str]| {
        assert!(Command::new("git")
            .current_dir(dir.path())
            .env("GIT_CONFIG_GLOBAL", &global)
            .args(args)
            .status()
            .unwrap()
            .success());
    };
    let hook = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_attestmr"))
            .current_dir(dir.path())
            .env("GIT_CONFIG_GLOBAL", &global)
            .arg("hook")
            .args(args)
            .output()
            .unwrap()
    };
    git(&["init", "-q"]);
    let path = dir.path().join(".git/hooks/pre-push");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, "#!/bin/sh\necho mine\n").unwrap();
    let o = hook(&["install"]);
    assert!(!o.status.success());
    assert!(
        stderr(&o).contains("not written by attestmr"),
        "{}",
        stderr(&o)
    );
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        "#!/bin/sh\necho mine\n"
    );
    let o = hook(&["uninstall"]);
    assert!(o.status.success());
    assert!(path.exists());
    std::fs::remove_file(&path).unwrap();
    assert!(hook(&["install"]).status.success());
    assert!(std::fs::read_to_string(&path)
        .unwrap()
        .contains("attestmr check --base"));
    assert!(hook(&["uninstall"]).status.success());
    assert!(!path.exists());
    git(&["config", "core.hooksPath", "/somewhere/shared"]);
    let o = hook(&["install"]);
    assert!(!o.status.success());
    assert!(stderr(&o).contains("core.hooksPath"));
}
