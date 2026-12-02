//! A run's attestation records approvals and results, and verifies.
#![allow(clippy::unwrap_used, clippy::expect_used)] // Panicking is how a test fails.

mod common;

use std::sync::Arc;

use async_trait::async_trait;
use attestmr_core::config::{BudgetConfig, Config};
use attestmr_core::{
    NewRun, Pipeline, Redactor, StepContext, StepError, StepHandler, StepKind, StepOutcome,
    StepRegistry, Store,
};
use attestmr_forge::attest::{predicate, sign, statement, verify, APPROVED_EVENT};
use serde_json::json;

struct Fixed(serde_json::Value);
#[async_trait]
impl StepHandler for Fixed {
    async fn run(&self, _: &StepContext) -> Result<StepOutcome, StepError> {
        Ok(StepOutcome::Completed(self.0.clone()))
    }
}

#[tokio::test]
async fn the_signed_record_names_approvers_and_results() {
    let data = tempfile::tempdir().unwrap();
    let store = Store::open_in(data.path(), Redactor::new()).await.unwrap();
    let run = store
        .create_run(NewRun {
            repo: "/srv/invoices".into(),
            base_ref: "main".into(),
            plan: vec![StepKind::Code, StepKind::Review],
        })
        .await
        .unwrap();
    let dir = attestmr_spec::SpecDir::new(data.path(), &run.id.to_string());
    dir.write(&common::spec(&run.id.to_string())).unwrap();
    attestmr_spec::approve(&dir, "alice", &[], true).unwrap();
    let mut reg = StepRegistry::new();
    reg.register(
        StepKind::Code,
        Arc::new(Fixed(
            json!({"branch": "attestmr/x", "hidden_tests": "passing", "not_delivered": []}),
        )),
    );
    reg.register(
        StepKind::Review,
        Arc::new(Fixed(
            json!({"findings": [common::agreed_finding()], "blocking": false}),
        )),
    );
    Pipeline::new(store.clone(), reg, BudgetConfig::default())
        .drive(run.id)
        .await
        .unwrap();
    store
        .append_event(run.id, None, APPROVED_EVENT, &json!({"by": "bob"}))
        .await
        .unwrap();

    let run = store.load_run(run.id).await.unwrap();
    let p = predicate(&store, data.path(), &run, &Config::default())
        .await
        .unwrap();
    assert_eq!(p["spec"]["approved_by"], "alice");
    assert_eq!(p["approvals"][0]["by"], "bob");
    assert_eq!(p["results"]["review_findings"], 1);
    assert_eq!(p["checks"].as_array().unwrap().len(), 2);

    let mut config = Config::default();
    config.policy.rules.push(attestmr_core::config::PolicyRule {
        name: "everything needs one approval".into(),
        paths: vec!["**".into()],
        new_dependency: false,
        migrations: false,
        approvals: 1,
        approvers: vec![],
        licenses: vec![],
        rollback: false,
    });
    let (json, md) = attestmr_forge::attest::evidence(&store, data.path(), &run, &config)
        .await
        .unwrap();
    assert!(
        md.contains("Spec approved by: alice") && md.contains("Merge request approved by: bob"),
        "{md}"
    );
    assert!(md.contains("ISO/IEC 27001:2022 A.8.32") && md.contains("SOC 2 CC8.1"));
    assert!(json["controls"].as_array().unwrap().len() >= 4);

    let (private, public) = attestmr_forge::attest::keygen();
    let st = statement("git+/srv/invoices@attestmr/x", &"c".repeat(40), p);
    let back = verify(&sign(&st, &private).unwrap(), &public).unwrap();
    assert_eq!(back["predicate"]["approvals"][0]["by"], "bob");
    assert_eq!(back["subject"][0]["digest"]["gitCommit"], "c".repeat(40));
}
