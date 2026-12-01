//! The cheat_check step on a real git history.
#![allow(clippy::unwrap_used, clippy::expect_used)] // Panicking is how a test fails.

use std::process::Command;
use std::sync::Arc;

use async_trait::async_trait;
use attestmr_core::config::{BudgetConfig, Config, FindingSeverity};
use attestmr_core::{
    NewRun, Pipeline, Redactor, StepContext, StepError, StepHandler, StepKind, StepOutcome,
    StepRegistry, Store,
};
use attestmr_quality::cheat_step::CheatCheckStep;
use attestmr_sandbox::UnavailableSandbox;
use attestmr_spec::spec::SCHEMA_VERSION;
use attestmr_spec::{InterfaceContract, Spec, SpecDir};
use attestmr_workers::step::CodeServices;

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
async fn reports_findings_and_the_visible_hidden_gap() {
    let repo = tempfile::tempdir().unwrap();
    git(repo.path(), &["init", "-q", "-b", "main"]);
    std::fs::create_dir_all(repo.path().join("tests")).unwrap();
    std::fs::write(
        repo.path().join("tests/test_a.py"),
        "def test_one():\n    assert f(3) == 9\n\ndef test_two():\n    assert f(4) == 16\n",
    )
    .unwrap();
    git(repo.path(), &["add", "-A"]);
    git(repo.path(), &["commit", "-qm", "init"]);
    git(repo.path(), &["checkout", "-qb", "work"]);
    std::fs::write(
        repo.path().join("tests/test_a.py"),
        "def test_one():\n    assert f(3) == 9\n",
    )
    .unwrap();
    git(repo.path(), &["commit", "-qam", "drop a test"]);

    let data = tempfile::tempdir().unwrap();
    let mut config = Config::default();
    config
        .policy
        .cheating
        .severity
        .insert("TEST_DELETED".into(), FindingSeverity::Medium);
    let store = Store::open_in(data.path(), Redactor::new()).await.unwrap();
    let run = store
        .create_run(NewRun {
            repo: repo.path().display().to_string(),
            base_ref: "main".into(),
            plan: vec![StepKind::Code, StepKind::Test, StepKind::CheatCheck],
        })
        .await
        .unwrap();
    let spec = Spec {
        schema_version: SCHEMA_VERSION,
        run_id: run.id.to_string(),
        bilingual: false,
        sources: vec![],
        requirements: vec![],
        contract: InterfaceContract::default(),
        non_goals: vec![],
        contradictions: vec![],
        flags: vec![],
        quarantined: vec![],
        notes: vec![],
    };
    let dir = SpecDir::new(data.path(), &run.id.to_string());
    dir.write(&spec).unwrap();
    attestmr_spec::approve(&dir, "a", &[], true).unwrap();

    let services = Arc::new(CodeServices {
        config,
        data_dir: data.path().to_path_buf(),
        sandbox: Arc::new(UnavailableSandbox {
            reason: "n/a".into(),
        }),
        redactor: Redactor::new(),
    });
    let mut reg = StepRegistry::new();
    reg.register(
        StepKind::Code,
        Arc::new(Fixed(
            serde_json::json!({"branch": "work", "not_delivered": [["REQ-001", 2]]}),
        )),
    );
    reg.register(
        StepKind::Test,
        Arc::new(Fixed(serde_json::json!({"tests_passed": true}))),
    );
    reg.register(StepKind::CheatCheck, Arc::new(CheatCheckStep(services)));
    let run = Pipeline::new(store, reg, BudgetConfig::default())
        .drive(run.id)
        .await
        .unwrap();

    let out = run
        .step(StepKind::CheatCheck)
        .unwrap()
        .output
        .clone()
        .unwrap();
    let findings = out["findings"].as_array().unwrap();
    assert_eq!(
        findings[0]["kind"], "VISIBLE_HIDDEN_GAP",
        "high severity first"
    );
    assert!(findings[0]["evidence"]
        .as_str()
        .unwrap()
        .contains("REQ-001 criterion 2"));
    let deleted = findings
        .iter()
        .find(|f| f["kind"] == "TEST_DELETED")
        .unwrap();
    assert_eq!(deleted["severity"], "medium", "configured override");
    assert_eq!(deleted["file"], "tests/test_a.py");
    assert_eq!(out["blocking"], true);
}
