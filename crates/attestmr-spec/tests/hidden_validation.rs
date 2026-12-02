//! Authoring and stub validation with a scripted author and a fake pytest.
#![allow(clippy::unwrap_used, clippy::expect_used)] // Panicking is how a test fails.

mod common;

use attestmr_core::config::SandboxConfig;
use attestmr_core::Role;
use attestmr_spec::hidden::conventions::TestConventions;
use attestmr_spec::hidden::{author_suite, AuthorContext, TestLanguage};
use attestmr_testkit::{FakeLlm, FakeSandbox};
use serde_json::json;

fn conventions() -> TestConventions {
    TestConventions {
        language: TestLanguage::Python,
        repo_framework: Some("pytest".into()),
        fixture_names: vec![],
    }
}

#[tokio::test]
async fn tautological_test_is_regenerated_once_then_dropped() {
    let spec = common::spec();
    let llm = FakeLlm::new("author-model");
    llm.on_role(
        Role::TestAuthor,
        &json!({"tests": [
            common::draft(1, "starts_pending", &common::good_test()),
            common::draft(2, "rejects_zero_days", "def test_req001_c2_rejects_zero_days():\n    assert True\n"),
        ]})
        .to_string(),
    );
    // The one regeneration attempt is still tautological.
    llm.on_role(
        Role::TestAuthor,
        &json!({"tests": [common::draft(2, "rejects_zero_days", "def test_req001_c2_rejects_zero_days():\n    x = 1\n    assert True\n")]}).to_string(),
    );
    let sandbox = FakeSandbox::new();
    common::fake_pytest(&sandbox);
    let conv = conventions();
    let out = author_suite(
        &spec,
        &AuthorContext {
            provider: &llm,
            judge: None,
            sandbox: &sandbox,
            sandbox_config: &SandboxConfig::default(),
            conventions: &conv,
            native: None,
        },
    )
    .await
    .unwrap();

    assert_eq!(
        out.tests.iter().map(|t| t.key.as_str()).collect::<Vec<_>>(),
        vec!["test_req001_c1_starts_pending"]
    );
    assert_eq!(out.dropped.len(), 1);
    assert!(
        out.dropped[0]
            .reason
            .contains("passes against an empty stub"),
        "{}",
        out.dropped[0].reason
    );
    assert_eq!(out.unverified.len(), 1);
    assert_eq!(
        (
            out.unverified[0].requirement.as_str(),
            out.unverified[0].criterion
        ),
        ("REQ-001", 2)
    );
    assert_eq!(llm.calls().len(), 2, "exactly one regeneration");
    // The regeneration request told the author what was wrong.
    assert!(llm.calls()[1].messages[0]
        .content
        .contains("passes against an empty stub"));
    // Stub validation never had network access.
    let runs = sandbox.calls();
    let pytest_run = runs
        .iter()
        .find(|s| {
            s.command.join(" ").contains("pytest -p") || s.command.join(" ").contains("-m pytest")
        })
        .unwrap();
    assert_eq!(pytest_run.network, attestmr_sandbox::Network::Off);
}

#[tokio::test]
async fn lint_and_import_problems_are_fixed_by_regeneration() {
    let spec = common::spec();
    let llm = FakeLlm::new("author-model");
    llm.on_role(
        Role::TestAuthor,
        &json!({"tests": [
            common::draft(1, "starts_pending", &format!("import requests\n{}", common::good_test())),
            common::draft(2, "rejects_zero_days", "import not_in_contract\n\ndef test_req001_c2_rejects_zero_days():\n    assert not_in_contract.x()\n"),
        ]})
        .to_string(),
    );
    llm.on_role(
        Role::TestAuthor,
        &json!({"tests": [common::draft(1, "starts_pending", &common::good_test())]}).to_string(),
    );
    llm.on_role(
        Role::TestAuthor,
        &json!({"tests": [common::draft(2, "rejects_zero_days",
            "import pytest\nfrom leave.service import submit_request\n\ndef test_req001_c2_rejects_zero_days():\n    with pytest.raises(ValueError):\n        submit_request(7, 0)\n")]})
        .to_string(),
    );
    let sandbox = FakeSandbox::new();
    common::fake_pytest(&sandbox);
    let conv = conventions();
    let out = author_suite(
        &spec,
        &AuthorContext {
            provider: &llm,
            judge: None,
            sandbox: &sandbox,
            sandbox_config: &SandboxConfig::default(),
            conventions: &conv,
            native: None,
        },
    )
    .await
    .unwrap();
    assert_eq!(out.tests.len(), 2, "{:?}", out.dropped);
    assert!(out.dropped.is_empty());
    assert!(out.unverified.is_empty());
    let first_retry = &llm.calls()[1].messages[0].content;
    assert!(
        first_retry.contains("lint: uses the network directly"),
        "{first_retry}"
    );
    let second_retry = &llm.calls()[2].messages[0].content;
    assert!(
        second_retry.contains("does not compile or import"),
        "{second_retry}"
    );
}

#[tokio::test]
async fn badly_tagged_tests_are_dropped_and_the_author_sees_no_source_code() {
    let spec = common::spec();
    let llm = FakeLlm::new("author-model");
    llm.on_role(
        Role::TestAuthor,
        &json!({"tests": [common::draft(1, "starts_pending", "def test_something_else():\n    assert submit_request(1, 1)\n"), common::draft(9, "nope", "x")]}).to_string(),
    );
    let sandbox = FakeSandbox::new();
    common::fake_pytest(&sandbox);
    let conv = conventions();
    let out = author_suite(
        &spec,
        &AuthorContext {
            provider: &llm,
            judge: None,
            sandbox: &sandbox,
            sandbox_config: &SandboxConfig::default(),
            conventions: &conv,
            native: None,
        },
    )
    .await
    .unwrap();
    assert!(out.tests.is_empty());
    assert_eq!(out.dropped.len(), 2);
    assert_eq!(out.unverified.len(), 2);
    let prompt = &llm.calls()[0];
    let text = format!(
        "{}{}",
        prompt.system.clone().unwrap_or_default(),
        prompt.messages[0].content
    );
    assert!(
        text.contains("def submit_request(employee_id: int, days: int) -> str"),
        "contract is given"
    );
    assert!(text.contains("source=\"approved requirement\""));
    assert!(
        !text.contains("def submit_request(employee_id, days):\n"),
        "no implementation source"
    );
}

#[tokio::test]
async fn the_judge_sends_unfaithful_tests_back_and_drops_repeat_offenders() {
    let mut spec = common::spec();
    spec.requirements[0].acceptance_criteria.truncate(1);
    let author = FakeLlm::new("author-model");
    let judge = FakeLlm::new("judge-model");
    author.on_role(
        Role::TestAuthor,
        &json!({"tests": [common::draft(1, "starts_pending", &common::good_test())]}).to_string(),
    );
    author.on_role(
        Role::TestAuthor,
        &json!({"tests": [common::draft(1, "starts_pending", &common::good_test())]}).to_string(),
    );
    let unfaithful =
        json!({"faithful": false, "reason": "checks the id, not the pending status"}).to_string();
    judge.on_role(Role::Judge, &unfaithful);
    judge.on_role(
        Role::Judge,
        &json!({"faithful": true, "reason": ""}).to_string(),
    );
    let sandbox = FakeSandbox::new();
    common::fake_pytest(&sandbox);
    let conv = conventions();
    let ctx = AuthorContext {
        provider: &author,
        judge: Some(&judge),
        sandbox: &sandbox,
        sandbox_config: &SandboxConfig::default(),
        conventions: &conv,
        native: None,
    };
    let out = author_suite(&spec, &ctx).await.unwrap();
    assert_eq!(out.tests.len(), 1, "{:?}", out.dropped);
    assert_eq!(
        judge.calls().len(),
        2,
        "judged, then judged again after the rewrite"
    );
    assert!(author.calls()[1].messages[0]
        .content
        .contains("checks the id, not the pending status"));
    let judged = &judge.calls()[0].messages[0].content;
    assert!(
        judged.contains("REQ-001") && judged.contains("def test_"),
        "the judge sees the criterion and the test"
    );

    // Still unfaithful after the rewrite: dropped, and the criterion is unverified.
    let author = FakeLlm::new("author-model");
    let judge = FakeLlm::new("judge-model");
    for _ in 0..2 {
        author.on_role(
            Role::TestAuthor,
            &json!({"tests": [common::draft(1, "starts_pending", &common::good_test())]})
                .to_string(),
        );
        judge.on_role(Role::Judge, &unfaithful);
    }
    let ctx = AuthorContext {
        provider: &author,
        judge: Some(&judge),
        ..ctx
    };
    let out = author_suite(&spec, &ctx).await.unwrap();
    assert!(out.tests.is_empty());
    assert!(
        out.dropped[0].reason.contains("judge: checks the id"),
        "{}",
        out.dropped[0].reason
    );
    assert_eq!(out.unverified.len(), 1);
}
