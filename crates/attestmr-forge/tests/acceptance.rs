//! Publishing the hidden tests as a permanent acceptance suite after approval.
#![allow(clippy::unwrap_used, clippy::expect_used)] // Panicking is how a test fails.

use std::collections::BTreeMap;
use std::process::Command;
use std::sync::Arc;

use async_trait::async_trait;
use attestmr_core::config::{BudgetConfig, Config};
use attestmr_core::{
    NewRun, Pipeline, Redactor, StepContext, StepError, StepHandler, StepKind, StepOutcome,
    StepRegistry, Store,
};
use attestmr_forge::step::{publish_acceptance_suite, OpenMrServices, ACCEPTANCE_DIR};
use attestmr_llm::Providers;
use attestmr_spec::hidden::{keygen, seal, HiddenSuite, HiddenTest, TestLanguage};
use attestmr_testkit::{FakeForge, ForgeCall};
use serde_json::json;

fn git(dir: &std::path::Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .current_dir(dir)
        .args([
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@e",
            "-c",
            "core.hooksPath=/dev/null",
        ])
        .args(args)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).into_owned()
}

struct Fixed(serde_json::Value);
#[async_trait]
impl StepHandler for Fixed {
    async fn run(&self, _: &StepContext) -> Result<StepOutcome, StepError> {
        Ok(StepOutcome::Completed(self.0.clone()))
    }
}

#[tokio::test]
async fn approved_runs_propose_their_hidden_tests_once() {
    let repo = tempfile::tempdir().unwrap();
    git(repo.path(), &["init", "-q", "-b", "main"]);
    std::fs::write(
        repo.path().join("app.py"),
        "def total(xs):\n    return sum(xs)\n",
    )
    .unwrap();
    git(repo.path(), &["add", "-A"]);
    git(repo.path(), &["commit", "-qm", "init"]);
    let data = tempfile::tempdir().unwrap();
    let store = Store::open_in(data.path(), Redactor::new()).await.unwrap();
    let run = store
        .create_run(NewRun {
            repo: repo.path().display().to_string(),
            base_ref: "main".into(),
            plan: vec![StepKind::Code],
        })
        .await
        .unwrap();
    let branch = format!("attestmr/{}-total", run.id);
    git(repo.path(), &["branch", &branch]);
    let mut reg = StepRegistry::new();
    reg.register(StepKind::Code, Arc::new(Fixed(json!({"branch": branch}))));
    Pipeline::new(store.clone(), reg, BudgetConfig::default())
        .drive(run.id)
        .await
        .unwrap();

    let (secret, _) = keygen();
    let suite = HiddenSuite {
        run_id: run.id.to_string(),
        spec_hash: "abc123".into(),
        language: TestLanguage::Python,
        author_model: "author".into(),
        tests: vec![HiddenTest { key: "test_req001_c1_sums".into(), requirement: "REQ-001".into(), criterion: 1, code: "from app import total\n\ndef test_req001_c1_sums():\n    assert total([1, 2]) == 3\n".into(), path: None }],
        unverified: vec![],
        dropped: vec![],
        native_language: None,
    };
    seal(data.path(), &suite, &secret).unwrap();
    let key_env = format!("ATTESTMR_TEST_ACCEPT_KEY_{}", std::process::id());
    // Only this test reads this variable.
    std::env::set_var(&key_env, &secret);

    let mut config = Config::default();
    config.policy.hidden_tests.seal_key_env = key_env.clone();
    let forge = Arc::new(FakeForge::new());
    let mut services = OpenMrServices {
        config: config.clone(),
        data_dir: data.path().to_path_buf(),
        forge: forge.clone(),
        providers: Providers::from_parts(BTreeMap::new(), BTreeMap::new()),
        redactor: Redactor::new(),
    };
    assert!(
        publish_acceptance_suite(&services, &store, run.id)
            .await
            .unwrap()
            .is_none(),
        "off by default"
    );
    assert!(forge.calls().is_empty());

    services.config.policy.hidden_tests.publish_after_approval = true;
    let mr = publish_acceptance_suite(&services, &store, run.id)
        .await
        .unwrap()
        .unwrap();
    let new_branch = format!("{branch}-acceptance");
    let calls = forge.calls();
    assert_eq!(
        calls[0],
        ForgeCall::Push {
            branch: new_branch.clone()
        }
    );
    let ForgeCall::OpenDraft(opened) = &calls[1] else {
        panic!("{calls:?}")
    };
    assert_eq!(
        (opened.head.as_str(), opened.base.as_str()),
        (new_branch.as_str(), "main")
    );
    assert!(
        opened.title.contains("REQ-001") && opened.body.contains("never shown to the coding agent")
    );

    let files = git(repo.path(), &["ls-tree", "-r", "--name-only", &new_branch]);
    for f in [
        format!("{ACCEPTANCE_DIR}/test_req001_c1_sums.py"),
        format!("{ACCEPTANCE_DIR}/conftest.py"),
        format!("{ACCEPTANCE_DIR}/README.md"),
    ] {
        assert!(files.lines().any(|l| l == f), "{f} missing from {files}");
    }
    let msg = git(repo.path(), &["log", "-1", "--format=%an|%s", &new_branch]);
    assert_eq!(msg.trim(), "AttestMR|test(REQ-001): add acceptance tests");

    // A second approval (or the merge) does not open another merge request.
    assert_eq!(
        publish_acceptance_suite(&services, &store, run.id)
            .await
            .unwrap(),
        Some(mr)
    );
    assert_eq!(forge.calls().len(), calls.len());
    std::env::remove_var(&key_env);
}
