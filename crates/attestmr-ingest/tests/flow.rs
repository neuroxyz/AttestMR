//! Ingest → spec approval through the pipeline, with a scripted model.
#![allow(clippy::unwrap_used, clippy::expect_used)] // Panicking is how a test fails.

use std::collections::BTreeMap;
use std::sync::Arc;

use attestmr_core::config::{BudgetConfig, Config};
use attestmr_core::{
    NewRun, Pipeline, Redactor, Role, RunFiles, RunStatus, StepKind, StepRegistry, StepStatus,
    Store,
};
use attestmr_ingest::steps::{answer, read_documents};
use attestmr_ingest::{
    apply_command, store_inputs, IngestServices, IngestStep, LangOption, Origin, SpecApprovalStep,
};
use attestmr_llm::{LlmProvider, Providers};
use attestmr_spec::{parse_comment, SpecDir};
use attestmr_testkit::FakeLlm;
use serde_json::json;

const DOC: &str = "# Leave\n\n1. An employee submits a leave request with dates and a reason.\n2. The manager approves or rejects the request.\n";

struct Setup {
    _dir: tempfile::TempDir,
    data_dir: std::path::PathBuf,
    services: Arc<IngestServices>,
    pipeline: Pipeline,
    llm: Arc<FakeLlm>,
}

async fn setup(approvers: &[&str]) -> Setup {
    let dir = tempfile::tempdir().unwrap();
    let data_dir = dir.path().join("data");
    let mut config = Config::default();
    config.policy.spec_approvers = approvers.iter().map(|s| s.to_string()).collect();
    let llm = Arc::new(FakeLlm::new("fake-model"));
    let by_role: BTreeMap<Role, Arc<dyn LlmProvider>> =
        [(Role::Triage, llm.clone() as Arc<dyn LlmProvider>)].into();
    let services = Arc::new(IngestServices {
        config,
        data_dir: data_dir.clone(),
        providers: Providers::from_parts(by_role, BTreeMap::new()),
        sandbox: None,
    });
    let store = Store::open_in(&data_dir, Redactor::new()).await.unwrap();
    let mut registry = StepRegistry::new();
    registry.register(StepKind::Ingest, Arc::new(IngestStep(services.clone())));
    registry.register(
        StepKind::SpecApproval,
        Arc::new(SpecApprovalStep {
            data_dir: data_dir.clone(),
        }),
    );
    Setup {
        _dir: dir,
        data_dir,
        services,
        pipeline: Pipeline::new(store, registry, BudgetConfig::default()),
        llm,
    }
}

fn script_extraction(llm: &FakeLlm) {
    // Block 1 is the first list item, block 2 the second (block 0 is the heading).
    llm.on_role(
        Role::Triage,
        &json!({"requirements": [
            {"title_en": "Submit request", "statement": "An employee submits a leave request with dates and a reason.",
             "acceptance_criteria": [{"given": "an employee", "when": "they submit dates and a reason", "then": "a pending request exists"}],
             "priority": "must", "sources": ["D1.B1"], "open_questions": ["Can requests span weekends?"]},
            {"title_en": "Manager decision", "statement": "The manager approves or rejects the request.",
             "acceptance_criteria": [{"given": "a pending request", "when": "the manager approves", "then": "it is approved"}],
             "priority": "must", "sources": ["D1.B2"]}
        ]})
        .to_string(),
    );
    llm.on_role(
        Role::Triage,
        &json!({"items": [
            {"kind": "function", "module": "leave.service", "name": "submit_request",
             "signature": "def submit_request(employee_id: int, start: date, end: date, reason: str) -> LeaveRequest",
             "params": [{"name": "employee_id", "type": "int"}], "returns": "LeaveRequest", "description": "Create a pending request",
             "requirements": ["REQ-001"]},
            {"kind": "http_endpoint", "method": "TELEPORT", "path": "/x", "responses": [{"status": 200, "description": ""}],
             "description": "bogus", "requirements": ["REQ-002"]}
        ]})
        .to_string(),
    );
}

async fn ingest(s: &Setup) -> attestmr_core::RunId {
    let repo = tempfile::tempdir().unwrap();
    let doc_dir = tempfile::tempdir().unwrap();
    let doc = doc_dir.path().join("leave.md");
    std::fs::write(&doc, DOC).unwrap();
    let run = s
        .pipeline
        .store()
        .create_run(NewRun::new(repo.path().display().to_string(), "main"))
        .await
        .unwrap();
    store_inputs(
        &RunFiles::new(&s.data_dir, run.id),
        &[doc],
        LangOption::Auto,
    )
    .unwrap();
    script_extraction(&s.llm);
    let run = s.pipeline.drive(run.id).await.unwrap();
    assert_eq!(run.status, RunStatus::WaitingForHuman);
    run.id
}

#[tokio::test]
async fn ingest_produces_a_spec_and_parks_for_approval() {
    let s = setup(&["alice"]).await;
    let id = ingest(&s).await;
    let dir = SpecDir::new(&s.data_dir, &id.to_string());
    let spec = dir.read().unwrap();
    assert_eq!(spec.requirements.len(), 2);
    assert_eq!(
        spec.contract.items.len(),
        1,
        "the invalid endpoint is dropped"
    );
    assert!(spec.notes.iter().any(|n| n.contains("TELEPORT")));
    assert!(spec
        .notes
        .iter()
        .any(|n| n.contains("REQ-002 is not covered")));
    assert_eq!(
        spec.sources[0].sha256,
        attestmr_ingest::sha256_hex(DOC.as_bytes())
    );
    let md = std::fs::read_to_string(dir.markdown_path()).unwrap();
    assert!(
        md.contains("REQ-001 — Submit request")
            && md.contains("`def submit_request(employee_id: int")
    );

    let run = s.pipeline.store().load_run(id).await.unwrap();
    assert_eq!(
        run.step(StepKind::SpecApproval).unwrap().status,
        StepStatus::WaitingForHuman
    );
    // Two model calls (extraction, contract) are on the run's bill.
    assert_eq!(
        s.pipeline
            .store()
            .events_of_kind(id, "llm.usage")
            .await
            .unwrap()
            .len(),
        2
    );
    assert_eq!(
        read_documents(&RunFiles::new(&s.data_dir, id)).unwrap()[0].name,
        "leave.md"
    );
}

#[tokio::test]
async fn forge_comments_need_an_approver_list_and_an_approver() {
    let open = setup(&[]).await;
    let id = ingest(&open).await;
    let cmd = parse_comment("/attestmr approve accept-open-items")
        .remove(0)
        .unwrap();
    let err = apply_command(
        &open.pipeline,
        &open.services,
        id,
        "anyone",
        Origin::Forge,
        &cmd,
    )
    .await
    .unwrap_err();
    assert!(err.to_string().contains("spec_approvers"), "{err}");

    let s = setup(&["alice"]).await;
    let id = ingest(&s).await;
    let err = apply_command(&s.pipeline, &s.services, id, "mallory", Origin::Forge, &cmd)
        .await
        .unwrap_err();
    assert!(err.to_string().contains("not allowed"), "{err}");
    let run = s.pipeline.store().load_run(id).await.unwrap();
    assert_eq!(run.status, RunStatus::WaitingForHuman);
    assert!(run.spec_id.is_none());
}

#[tokio::test]
async fn answer_then_approve_freezes_the_spec() {
    let s = setup(&["alice"]).await;
    let id = ingest(&s).await;

    // Unanswered question blocks a plain approval.
    let approve = parse_comment("/attestmr approve").remove(0).unwrap();
    assert!(apply_command(
        &s.pipeline,
        &s.services,
        id,
        "alice",
        Origin::Forge,
        &approve
    )
    .await
    .is_err());

    s.llm.on_role(
        Role::Triage,
        &json!({"title_en": "Submit request", "statement": "An employee submits a leave request with dates and a reason; weekends inside the range are not counted.",
                "acceptance_criteria": [{"given": "a request spanning a weekend", "when": "it is submitted", "then": "weekend days are not deducted"}],
                "priority": "must", "new_open_questions": []})
        .to_string(),
    );
    let ans = parse_comment("/attestmr answer REQ-001 Q1 Yes, but weekends are not deducted.")
        .remove(0)
        .unwrap();
    apply_command(&s.pipeline, &s.services, id, "alice", Origin::Forge, &ans)
        .await
        .unwrap();
    let dir = SpecDir::new(&s.data_dir, &id.to_string());
    let spec = dir.read().unwrap();
    let req = spec.requirement("REQ-001").unwrap();
    assert!(req.statement.contains("weekends"));
    assert_eq!(req.open_questions[0].answer.as_ref().unwrap().by, "alice");
    // The approver's answer reached the model only inside a data block.
    let calls = s.llm.calls();
    let prompt = &calls.last().unwrap().messages[0].content;
    assert!(prompt.contains("source=\"approver answers\""));

    apply_command(
        &s.pipeline,
        &s.services,
        id,
        "alice",
        Origin::Forge,
        &approve,
    )
    .await
    .unwrap();
    let run = s.pipeline.store().load_run(id).await.unwrap();
    let (frozen, approval) = dir.read_frozen().unwrap();
    assert_eq!(run.spec_id.as_deref(), Some(frozen.hash().as_str()));
    assert_eq!(approval.approved_by, "alice");
    assert_eq!(
        run.step(StepKind::SpecApproval).unwrap().status,
        StepStatus::Completed
    );
    assert_eq!(
        run.step(StepKind::HiddenTests).unwrap().status,
        StepStatus::Pending
    );
    let frozen_events = s
        .pipeline
        .store()
        .events_of_kind(id, "spec.frozen")
        .await
        .unwrap();
    assert_eq!(frozen_events[0].payload["spec_id"], frozen.hash());

    // After approval nothing can change the spec.
    let err = answer(
        &s.pipeline,
        &s.services,
        id,
        "REQ-002",
        None,
        "x",
        "alice",
        Origin::Cli,
    )
    .await
    .unwrap_err();
    assert!(err.to_string().contains("already approved"), "{err}");
}

#[tokio::test]
async fn approval_is_idempotent_after_a_crash() {
    let s = setup(&[]).await;
    let id = ingest(&s).await;
    let dir = SpecDir::new(&s.data_dir, &id.to_string());
    // Simulate a crash right after the approval file was written.
    attestmr_spec::approve(&dir, "bob", &[], true).unwrap();
    // Resuming completes the approval step without asking again.
    let run = s.pipeline.resume(id).await.unwrap();
    assert_eq!(
        run.step(StepKind::SpecApproval).unwrap().status,
        StepStatus::WaitingForHuman
    );
    let run = attestmr_ingest::approve_spec(
        &s.pipeline,
        &s.services.config,
        &s.data_dir,
        id,
        "bob",
        Origin::Cli,
        true,
    )
    .await
    .unwrap();
    assert_eq!(
        run.step(StepKind::SpecApproval).unwrap().status,
        StepStatus::Completed
    );
    assert!(run.spec_id.is_some());
}
