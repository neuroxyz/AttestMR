//! The hidden_tests pipeline step end to end with fakes.
#![allow(clippy::unwrap_used, clippy::expect_used)] // Panicking is how a test fails.

mod common;

use std::collections::BTreeMap;
use std::sync::Arc;

use attestmr_core::config::{BudgetConfig, Config};
use attestmr_core::{
    NewRun, Pipeline, Redactor, Role, RunStatus, StepKind, StepRegistry, StepStatus, Store,
};
use attestmr_llm::{LlmProvider, Providers};
use attestmr_spec::hidden::{keygen, unseal, HiddenServices, HiddenTestsStep};
use attestmr_spec::SpecDir;
use attestmr_testkit::{FakeLlm, FakeSandbox};
use serde_json::json;

struct Done;
#[async_trait::async_trait]
impl attestmr_core::StepHandler for Done {
    async fn run(
        &self,
        _: &attestmr_core::StepContext,
    ) -> Result<attestmr_core::StepOutcome, attestmr_core::StepError> {
        Ok(attestmr_core::StepOutcome::Completed(json!({})))
    }
}

async fn setup(
    coder_model: &str,
    key_env: &str,
) -> (
    tempfile::TempDir,
    Pipeline,
    Arc<FakeLlm>,
    attestmr_core::RunId,
    std::path::PathBuf,
) {
    let dir = tempfile::tempdir().unwrap();
    let data_dir = dir.path().join("data");
    let repo = dir.path().join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    std::fs::write(repo.join("pyproject.toml"), "[tool.pytest.ini_options]\n").unwrap();
    let mut config = Config::from_toml(&format!(
        r#"
        [providers.c]
        kind = "anthropic"
        model = "{coder_model}"
        roles = ["coder"]
        [providers.t]
        kind = "anthropic"
        model = "author-model"
        roles = ["test_author"]
        [policy.hidden_tests]
        seal_key_env = "{key_env}"
        "#
    ))
    .unwrap();
    config.project.languages = vec![attestmr_core::config::Language::Python];
    let llm = Arc::new(FakeLlm::new("author-model"));
    let sandbox = FakeSandbox::new();
    common::fake_pytest(&sandbox);
    let by_role: BTreeMap<Role, Arc<dyn LlmProvider>> =
        [(Role::TestAuthor, llm.clone() as Arc<dyn LlmProvider>)].into();
    let services = Arc::new(HiddenServices {
        config,
        data_dir: data_dir.clone(),
        providers: Providers::from_parts(by_role, BTreeMap::new()),
        sandbox: Arc::new(sandbox),
        redactor: Redactor::new(),
        allow_same_model: false,
    });
    let store = Store::open_in(&data_dir, Redactor::new()).await.unwrap();
    let mut reg = StepRegistry::new();
    reg.register(StepKind::Ingest, Arc::new(Done));
    reg.register(StepKind::SpecApproval, Arc::new(Done));
    reg.register(StepKind::HiddenTests, Arc::new(HiddenTestsStep(services)));
    let pipeline = Pipeline::new(store.clone(), reg, BudgetConfig::default());
    let run = store
        .create_run(NewRun {
            repo: repo.display().to_string(),
            base_ref: "main".into(),
            plan: vec![
                StepKind::Ingest,
                StepKind::SpecApproval,
                StepKind::HiddenTests,
            ],
        })
        .await
        .unwrap();
    // Approved, frozen spec for the run.
    let mut spec = common::spec();
    spec.run_id = run.id.to_string();
    let spec_dir = SpecDir::new(&data_dir, &run.id.to_string());
    spec_dir.write(&spec).unwrap();
    attestmr_spec::approve(&spec_dir, "alice", &[], true).unwrap();
    (dir, pipeline, llm, run.id, data_dir)
}

#[tokio::test]
async fn seals_tests_and_logs_only_hashes() {
    let (secret, _) = keygen();
    std::env::set_var("PG_TEST_SEAL_KEY_A", &secret);
    let (_dir, pipeline, llm, id, data_dir) = setup("coder-model", "PG_TEST_SEAL_KEY_A").await;
    llm.on_role(
        Role::TestAuthor,
        &json!({"tests": [common::draft(1, "starts_pending", &common::good_test())]}).to_string(),
    );

    let run = pipeline.drive(id).await.unwrap();
    assert_eq!(run.status, RunStatus::Completed, "{:?}", run.steps);
    let step = run.step(StepKind::HiddenTests).unwrap();
    assert_eq!(step.output.as_ref().unwrap()["tests"], 1);
    assert_eq!(
        step.output.as_ref().unwrap()["unverified"]
            .as_array()
            .unwrap()
            .len(),
        1
    );

    let suite = unseal(&data_dir, &id.to_string(), &secret).unwrap();
    assert_eq!(suite.tests[0].requirement, "REQ-001");
    assert_eq!(suite.author_model, "author-model");

    let events = pipeline.store().events(id).await.unwrap();
    let sealed = events
        .iter()
        .find(|e| e.kind == "hidden_tests.sealed")
        .unwrap();
    assert_eq!(
        sealed.payload["tests"][0]["sha256"].as_str().unwrap().len(),
        64
    );
    let all = serde_json::to_string(&events).unwrap();
    assert!(
        !all.contains("== 'pending'"),
        "test code must not be in the event log"
    );
    assert!(
        !all.contains(&secret),
        "the seal key must not be in the event log"
    );
}

#[tokio::test]
async fn same_model_and_missing_key_fail_before_any_model_call() {
    let (secret, _) = keygen();
    std::env::set_var("PG_TEST_SEAL_KEY_B", &secret);
    let (_d, pipeline, llm, id, _) = setup("author-model", "PG_TEST_SEAL_KEY_B").await;
    let run = pipeline.drive(id).await.unwrap();
    assert_eq!(run.status, RunStatus::Failed);
    assert!(run
        .step(StepKind::HiddenTests)
        .unwrap()
        .error
        .as_ref()
        .unwrap()
        .contains("same model"));
    assert!(llm.calls().is_empty());

    let (_d2, pipeline, llm, id, _) = setup("coder-model", "PG_TEST_SEAL_KEY_UNSET_C").await;
    let run = pipeline.drive(id).await.unwrap();
    assert_eq!(
        run.step(StepKind::HiddenTests).unwrap().status,
        StepStatus::Failed
    );
    assert!(run
        .step(StepKind::HiddenTests)
        .unwrap()
        .error
        .as_ref()
        .unwrap()
        .contains("seal keygen"));
    assert!(llm.calls().is_empty());
}

#[tokio::test]
async fn a_follow_up_run_reuses_tests_of_unchanged_requirements() {
    let (secret, _) = keygen();
    std::env::set_var("PG_TEST_SEAL_KEY_C", &secret);
    let (_dir, pipeline, llm, parent, data_dir) = setup("coder-model", "PG_TEST_SEAL_KEY_C").await;
    llm.on_role(
        Role::TestAuthor,
        &json!({"tests": [common::draft(1, "starts_pending", &common::good_test())]}).to_string(),
    );
    assert_eq!(
        pipeline.drive(parent).await.unwrap().status,
        RunStatus::Completed
    );
    let calls_after_parent = llm.calls().len();

    // The edited spec keeps REQ-001 as it was and adds REQ-002.
    let store = pipeline.store().clone();
    let parent_run = store.load_run(parent).await.unwrap();
    let child = store
        .create_run(NewRun {
            repo: parent_run.repo.clone(),
            base_ref: "main".into(),
            plan: vec![
                StepKind::Ingest,
                StepKind::SpecApproval,
                StepKind::HiddenTests,
            ],
        })
        .await
        .unwrap();
    let mut spec = common::spec();
    spec.run_id = child.id.to_string();
    let mut added = spec.requirements[0].clone();
    added.id = "REQ-002".into();
    added.title_en = "Cancel a request".into();
    spec.requirements.push(added);
    let dir = SpecDir::new(&data_dir, &child.id.to_string());
    dir.write(&spec).unwrap();
    dir.set_parent(&parent.to_string()).unwrap();
    attestmr_spec::approve(&dir, "alice", &[], true).unwrap();
    llm.on_role(
        Role::TestAuthor,
        &json!({"tests": [common::draft(1, "cancels", &common::good_test().replace("REQ-001", "REQ-002"))]}).to_string(),
    );

    let run = pipeline.drive(child.id).await.unwrap();
    assert_eq!(run.status, RunStatus::Completed, "{:?}", run.steps);
    let out = run
        .step(StepKind::HiddenTests)
        .unwrap()
        .output
        .clone()
        .unwrap();
    assert_eq!(out["reused_from_parent"], json!(["REQ-001"]));
    let prompts: Vec<String> = llm.calls()[calls_after_parent..]
        .iter()
        .map(|c| format!("{:?}", c.messages))
        .collect();
    assert_eq!(prompts.len(), 1, "only the new requirement is authored");
    assert!(prompts[0].contains("REQ-002") && !prompts[0].contains("\"id\": \"REQ-001\""));
    let suite = unseal(&data_dir, &child.id.to_string(), &secret).unwrap();
    let reqs: std::collections::BTreeSet<&str> =
        suite.tests.iter().map(|t| t.requirement.as_str()).collect();
    assert!(
        reqs.contains("REQ-001"),
        "the parent's test is carried over"
    );
}
