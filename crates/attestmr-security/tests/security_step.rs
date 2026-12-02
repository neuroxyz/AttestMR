//! The security step end to end with fakes.
#![allow(clippy::unwrap_used, clippy::expect_used)] // Panicking is how a test fails.

use std::collections::BTreeMap;
use std::process::Command;
use std::sync::Arc;

use async_trait::async_trait;
use attestmr_core::config::{BudgetConfig, Config};
use attestmr_core::{
    NewRun, Pipeline, Redactor, Role, RunStatus, StepContext, StepError, StepHandler, StepKind,
    StepOutcome, StepRegistry, Store,
};
use attestmr_llm::{LlmProvider, Providers};
use attestmr_sandbox::SandboxSpec;
use attestmr_security::step::{record_dismissal, SecurityServices, SecurityStep};
use attestmr_testkit::{FakeLlm, FakeSandbox};
use wiremock::matchers::method;
use wiremock::{Mock, MockServer, ResponseTemplate};

fn fixture(name: &str) -> String {
    std::fs::read_to_string(format!(
        "{}/tests/fixtures/{name}",
        env!("CARGO_MANIFEST_DIR")
    ))
    .unwrap()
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

struct Fixed(serde_json::Value);
#[async_trait]
impl StepHandler for Fixed {
    async fn run(&self, _: &StepContext) -> Result<StepOutcome, StepError> {
        Ok(StepOutcome::Completed(self.0.clone()))
    }
}

#[tokio::test]
async fn triage_advises_humans_dismiss_and_missing_packages_block() {
    let repo = tempfile::tempdir().unwrap();
    git(repo.path(), &["init", "-q", "-b", "main"]);
    std::fs::create_dir_all(repo.path().join("src")).unwrap();
    std::fs::write(repo.path().join("src/export.py"), "import subprocess\n").unwrap();
    std::fs::write(repo.path().join("requirements.txt"), "requests==2.32.0\n").unwrap();
    git(repo.path(), &["add", "-A"]);
    git(repo.path(), &["commit", "-qm", "init"]);
    git(repo.path(), &["checkout", "-qb", "work"]);
    std::fs::write(
        repo.path().join("src/export.py"),
        // The scanner fixture reports lines 14 and 20; both are new here.
        "import subprocess\n\n# step 2\n# step 3\n# step 4\n# step 5\n# step 6\n# step 7\n# step 8\n# step 9\n# step 10\n# step 11\n# step 12\n\ndef run(cmd):\n    return subprocess.run(cmd, shell=True)\n\n\ndef run_again(cmd):\n    return subprocess.run(cmd, shell=True)\n",
    )
    .unwrap();
    std::fs::write(
        repo.path().join("requirements.txt"),
        "requests==2.32.0\nhallucinated-pdf-utils==1.0\n",
    )
    .unwrap();
    git(repo.path(), &["commit", "-qam", "feat"]);

    let sb = FakeSandbox::new();
    sb.on("--version", FakeSandbox::ok("1.0"));
    sb.on(" version", FakeSandbox::ok("8"));
    sb.on_fn("semgrep scan", |s: &SandboxSpec| {
        std::fs::write(
            s.workdir.join(".pg-semgrep.sarif"),
            fixture("semgrep.sarif"),
        )
        .unwrap();
        FakeSandbox::ok("")
    });
    sb.on_fn("gitleaks git", |s: &SandboxSpec| {
        std::fs::write(
            s.workdir.join(".pg-gitleaks.sarif"),
            r#"{"version":"2.1.0","runs":[{"tool":{"driver":{"name":"gitleaks"}},"results":[]}]}"#,
        )
        .unwrap();
        FakeSandbox::ok("")
    });
    sb.on_fn("osv-scanner scan", |s: &SandboxSpec| {
        std::fs::write(s.workdir.join(".pg-osv.json"), r#"{"results":[]}"#).unwrap();
        FakeSandbox::ok("")
    });
    let registry = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(404))
        .mount(&registry)
        .await;

    let data = tempfile::tempdir().unwrap();
    let store = Store::open_in(data.path(), Redactor::new()).await.unwrap();
    let run = store
        .create_run(NewRun {
            repo: repo.path().display().to_string(),
            base_ref: "main".into(),
            plan: vec![StepKind::Code, StepKind::Security],
        })
        .await
        .unwrap();

    // The (fake) model calls the high-severity finding a false positive.
    let llm = Arc::new(FakeLlm::new("triage-model"));
    let (high_id, low_id) = {
        let (f, _) =
            attestmr_security::sarif::import(&fixture("semgrep.sarif"), &Redactor::new()).unwrap();
        (f[0].id.clone(), f[1].id.clone())
    };
    llm.on_role(
        Role::Triage,
        &serde_json::json!({"items": [
            {"id": high_id, "explanation": "shell=True with a caller-supplied command allows injection", "likely_false_positive": true, "reasoning": "cmd may be constant"},
            {"id": "SEC-invented", "explanation": "x", "likely_false_positive": true, "reasoning": "x"}
        ]})
        .to_string(),
    );
    record_dismissal(
        &store,
        run.id,
        &low_id,
        "alice",
        "style issue, tracked elsewhere",
    )
    .await
    .unwrap();

    let mut config = Config::default();
    config.security.registry_urls = BTreeMap::from([
        ("pypi".into(), registry.uri()),
        ("pypistats".into(), registry.uri()),
    ]);
    let by_role: BTreeMap<Role, Arc<dyn LlmProvider>> =
        [(Role::Triage, llm.clone() as Arc<dyn LlmProvider>)].into();
    let services = Arc::new(SecurityServices {
        config,
        data_dir: data.path().to_path_buf(),
        sandbox: Arc::new(sb),
        redactor: Redactor::new(),
        providers: Providers::from_parts(by_role, BTreeMap::new()),
    });
    let mut reg = StepRegistry::new();
    reg.register(
        StepKind::Code,
        Arc::new(Fixed(serde_json::json!({"branch": "work"}))),
    );
    reg.register(StepKind::Security, Arc::new(SecurityStep(services.clone())));
    let pipeline = Pipeline::new(store.clone(), reg, BudgetConfig::default());
    let run = pipeline.drive(run.id).await.unwrap();
    // A second run of the same, unchanged branch reuses every file's scan.
    let again = store
        .create_run(NewRun {
            repo: repo.path().display().to_string(),
            base_ref: "main".into(),
            plan: vec![StepKind::Code, StepKind::Security],
        })
        .await
        .unwrap();
    let again = pipeline.drive(again.id).await.unwrap();
    let reused = again
        .step(StepKind::Security)
        .unwrap()
        .output
        .as_ref()
        .unwrap()["reused_scans"]
        .clone();
    assert_eq!(
        reused,
        serde_json::json!(2),
        "both changed files came from the cache"
    );
    assert_eq!(
        again
            .step(StepKind::Security)
            .unwrap()
            .output
            .as_ref()
            .unwrap()["findings"]
            .as_array()
            .unwrap()
            .len(),
        run.step(StepKind::Security)
            .unwrap()
            .output
            .as_ref()
            .unwrap()["findings"]
            .as_array()
            .unwrap()
            .len(),
        "the same findings, from the cache"
    );
    assert_eq!(run.status, RunStatus::Completed, "{:?}", run.steps);

    let out = run
        .step(StepKind::Security)
        .unwrap()
        .output
        .clone()
        .unwrap();
    let findings = out["findings"].as_array().unwrap();
    let high = findings.iter().find(|f| f["id"] == high_id).unwrap();
    assert_eq!(
        high["status"]["state"], "open",
        "a model opinion never dismisses"
    );
    assert_eq!(high["triage"]["likely_false_positive"], true);
    let low = findings.iter().find(|f| f["id"] == low_id).unwrap();
    assert_eq!(low["status"]["by"], "alice");
    let pkg = out["packages"].as_array().unwrap();
    assert!(pkg
        .iter()
        .any(|p| p["dependency"]["name"] == "hallucinated-pdf-utils"
            && p["check"] == "EXISTS"
            && p["blocking"] == true));
    assert_eq!(out["blocking"], true);
    let blocking: Vec<&str> = out["gate"]["blocking"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|v| v.as_str())
        .collect();
    assert!(
        blocking.contains(&high_id.as_str())
            && blocking
                .iter()
                .any(|b| b.starts_with("hallucinated-pdf-utils"))
    );
    assert!(data
        .path()
        .join("runs")
        .join(run.id.to_string())
        .join("security.sarif")
        .exists());
    let versions: Vec<&str> = out["tools"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|t| t["version"].as_str())
        .collect();
    assert!(!versions.is_empty());
}
