//! The risk step routes by score and expands codeowners.
#![allow(clippy::unwrap_used, clippy::expect_used)] // Panicking is how a test fails.

use std::process::Command;
use std::sync::Arc;

use async_trait::async_trait;
use attestmr_core::config::{BudgetConfig, Config};
use attestmr_core::{
    NewRun, Pipeline, Redactor, StepContext, StepError, StepHandler, StepKind, StepOutcome,
    StepRegistry, Store,
};
use attestmr_quality::risk_step::RiskStep;
use attestmr_sandbox::UnavailableSandbox;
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

async fn route_for(change: &str, sensitive: &[&str]) -> serde_json::Value {
    let repo = tempfile::tempdir().unwrap();
    let r = repo.path();
    git(r, &["init", "-q", "-b", "main"]);
    std::fs::create_dir_all(r.join("src/auth")).unwrap();
    std::fs::create_dir_all(r.join(".github")).unwrap();
    std::fs::write(r.join(".github/CODEOWNERS"), "/src/auth/ @security-leads\n").unwrap();
    std::fs::write(r.join("src/auth/login.py"), "def login(u):\n    return u\n").unwrap();
    std::fs::write(r.join("src/docs.py"), "def title():\n    return 'x'\n").unwrap();
    git(r, &["add", "-A"]);
    git(r, &["commit", "-qm", "init"]);
    git(r, &["checkout", "-qb", "work"]);
    let content = if change.contains("auth") {
        "import hmac\n\ndef login(u):\n    return u.strip()\n"
    } else {
        "def title():\n    return 'y'\n"
    };
    std::fs::write(r.join(change), content).unwrap();
    git(r, &["commit", "-qam", "change"]);

    let data = tempfile::tempdir().unwrap();
    let mut config = Config::default();
    config.paths.sensitive = sensitive.iter().map(|s| s.to_string()).collect();
    config.policy.required_approvers = vec!["@release-manager".into()];
    // A tight table so a single sensitive file lands in "high".
    config.policy.routing[2].min_score = 15;
    let store = Store::open_in(data.path(), Redactor::new()).await.unwrap();
    let run = store
        .create_run(NewRun {
            repo: r.display().to_string(),
            base_ref: "main".into(),
            plan: vec![StepKind::Code, StepKind::Risk],
        })
        .await
        .unwrap();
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
        Arc::new(Fixed(serde_json::json!({"branch": "work"}))),
    );
    reg.register(StepKind::Risk, Arc::new(RiskStep(services)));
    let run = Pipeline::new(store, reg, BudgetConfig::default())
        .drive(run.id)
        .await
        .unwrap();
    run.step(StepKind::Risk).unwrap().output.clone().unwrap()
}

#[tokio::test]
async fn sensitive_change_gets_the_high_route() {
    let out = route_for("src/auth/login.py", &["**/auth/**"]).await;
    assert_eq!(out["route"], "high", "{out:#}");
    assert_eq!(out["judge"], true);
    assert_eq!(out["mutation_required"], true);
    assert_eq!(
        out["required_approvers"],
        serde_json::json!(["@release-manager", "@security-leads"])
    );
    assert!(out["factors"]
        .as_array()
        .unwrap()
        .iter()
        .any(|f| f["name"] == "sensitive_paths" && f["points"].as_u64().unwrap() > 0));
}

#[tokio::test]
async fn harmless_change_gets_the_low_route() {
    let out = route_for("src/docs.py", &[]).await;
    assert_eq!(out["route"], "low", "{out:#}");
    assert_eq!(out["reviewers"], 1);
    assert_eq!(
        out["required_approvers"],
        serde_json::json!(["@release-manager"])
    );
}
