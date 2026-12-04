//! Structured-output retries and budget metering, using the scripted FakeLlm.
#![allow(clippy::unwrap_used, clippy::expect_used)] // Panicking is how a test fails.

use attestmr_core::config::{BudgetConfig, ModelPricing};
use attestmr_core::{CostLedger, NewRun, Redactor, Role, StepKind, Store, Usd};
use attestmr_llm::{complete_structured, CompletionRequest, LlmError, MeteredProvider};
use attestmr_testkit::FakeLlm;
use schemars::JsonSchema;
use serde::Deserialize;

#[derive(Debug, Deserialize, JsonSchema, PartialEq)]
struct Verdict {
    requirement: String,
    /// Between 0 and 1.
    #[schemars(range(min = 0.0, max = 1.0))]
    confidence: f64,
}

fn request() -> CompletionRequest {
    CompletionRequest::new(Role::Triage)
        .system("Classify.")
        .user("REQ-001: users can log in")
}

#[tokio::test]
async fn valid_first_answer_needs_no_retry() {
    let llm = FakeLlm::new("m");
    llm.on_role(
        Role::Triage,
        r#"{"requirement":"REQ-001","confidence":0.9}"#,
    );
    let out = complete_structured::<Verdict>(&llm, request())
        .await
        .unwrap();
    assert_eq!(out.value.requirement, "REQ-001");
    assert_eq!(llm.calls().len(), 1);
    // The schema is put into the system prompt.
    assert!(llm.calls()[0]
        .system
        .as_deref()
        .unwrap()
        .contains("\"confidence\""));
}

#[tokio::test]
async fn retries_with_the_validation_error_then_succeeds() {
    let llm = FakeLlm::new("m");
    llm.on_role(Role::Triage, "Sure! Here is my answer.")
        .on_role(Role::Triage, r#"{"requirement":"REQ-001","confidence":7}"#)
        .on_role(
            Role::Triage,
            "```json\n{\"requirement\":\"REQ-001\",\"confidence\":0.5}\n```",
        );
    let out = complete_structured::<Verdict>(&llm, request())
        .await
        .unwrap();
    assert_eq!(out.value.confidence, 0.5);
    assert_eq!(out.responses.len(), 3);

    let calls = llm.calls();
    assert_eq!(calls.len(), 3);
    let second = calls[1].messages.last().unwrap();
    assert!(
        second.content.contains("no JSON value"),
        "{}",
        second.content
    );
    let third = calls[2].messages.last().unwrap();
    assert!(third.content.contains("/confidence"), "{}", third.content);
    // Each retry carries the rejected answer so the model can correct it.
    assert_eq!(calls[2].messages.len(), 5);
}

#[tokio::test]
async fn gives_up_after_two_repairs() {
    let llm = FakeLlm::new("m");
    for _ in 0..3 {
        llm.on_role(Role::Triage, r#"{"requirement": 1}"#);
    }
    let err = complete_structured::<Verdict>(&llm, request())
        .await
        .unwrap_err();
    assert!(
        matches!(err, LlmError::StructuredOutput { attempts: 3, .. }),
        "{err}"
    );
    assert_eq!(llm.calls().len(), 3);
    assert_eq!(llm.unused(), 0);
}

#[tokio::test]
async fn truncated_output_is_retried_with_a_hint() {
    let llm = FakeLlm::new("m");
    llm.truncated(Role::Triage, r#"{"requirement":"REQ"#)
        .on_role(Role::Triage, r#"{"requirement":"REQ-001","confidence":1}"#);
    complete_structured::<Verdict>(&llm, request())
        .await
        .unwrap();
    assert!(llm.calls()[1]
        .messages
        .last()
        .unwrap()
        .content
        .contains("token limit"));
}

#[tokio::test]
async fn native_schema_is_passed_when_supported() {
    let llm = FakeLlm::new("m").with_native_structured_output();
    llm.on_role(Role::Triage, r#"{"requirement":"REQ-001","confidence":1}"#);
    complete_structured::<Verdict>(&llm, request())
        .await
        .unwrap();
    assert!(llm.calls()[0].json_schema.is_some());
}

#[tokio::test]
async fn metered_provider_records_usage_and_enforces_budget() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open_in(dir.path(), Redactor::new()).await.unwrap();
    let run = store.create_run(NewRun::new("/r", "main")).await.unwrap();
    let budget = BudgetConfig {
        max_usd_per_run: Some(Usd::from_dollars(0.05)),
        ..BudgetConfig::default()
    };
    let ledger = CostLedger::load(store.clone(), run.id, budget)
        .await
        .unwrap();
    // $10 per million output tokens; 4096 max output => worst case ~$0.041 per call.
    let price = ModelPricing {
        input_per_mtok: 1.0,
        output_per_mtok: 10.0,
        cache_read_per_mtok: None,
        cache_write_per_mtok: None,
    };
    let llm = FakeLlm::new("m");
    llm.on_role(Role::Triage, &"x".repeat(4000))
        .on_role(Role::Triage, "unused");
    let metered = MeteredProvider::new(&llm, Some(price), ledger.clone(), StepKind::Ingest);

    let resp = attestmr_llm::LlmProvider::complete(&metered, &request())
        .await
        .unwrap();
    assert_eq!(resp.usage.output_tokens, 1000);
    let spent = ledger.spent().total;
    assert!(spent > Usd::ZERO);

    // The second call's worst case would cross $0.05, so it is refused before sending.
    let err = attestmr_llm::LlmProvider::complete(&metered, &request())
        .await
        .unwrap_err();
    assert!(matches!(err, LlmError::Budget(_)), "{err}");
    assert_eq!(llm.calls().len(), 1);

    let usage = store.events_of_kind(run.id, "llm.usage").await.unwrap();
    assert_eq!(usage.len(), 1);
    assert_eq!(usage[0].payload["role"], "triage");
    assert_eq!(store.load_run(run.id).await.unwrap().cost.total, spent);
}

#[tokio::test]
async fn a_provider_reported_cost_counts_when_no_price_is_configured() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open_in(dir.path(), Redactor::new()).await.unwrap();
    let run = store.create_run(NewRun::new("/r", "main")).await.unwrap();
    let ledger = CostLedger::load(store.clone(), run.id, BudgetConfig::default())
        .await
        .unwrap();
    let llm = FakeLlm::new("sonnet").with_reported_cost(0.25);
    llm.on_role(Role::Triage, "x");
    let metered = MeteredProvider::new(&llm, None, ledger.clone(), StepKind::Ingest);
    attestmr_llm::LlmProvider::complete(&metered, &request())
        .await
        .unwrap();
    assert_eq!(ledger.spent().total, Usd::from_dollars(0.25));
}
