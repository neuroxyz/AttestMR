//! Tier assignment with two scripted reviewers and a scripted proof runner.
#![allow(clippy::unwrap_used, clippy::expect_used)] // Panicking is how a test fails.

use async_trait::async_trait;
use attestmr_core::Role;
use attestmr_review::debate::{debate, Reviewers, Tier};
use attestmr_review::model::Proof;
use attestmr_review::verify::{ProofRunner, Revision, RunOutcome};
use attestmr_review::ReviewInput;
use attestmr_spec::spec::SCHEMA_VERSION;
use attestmr_spec::{InterfaceContract, Spec};
use attestmr_testkit::FakeLlm;
use serde_json::json;

/// Proofs whose code says "BUG" reproduce on head and pass on base.
struct Runner;
#[async_trait]
impl ProofRunner for Runner {
    async fn run(&self, proof: &Proof, revision: Revision) -> RunOutcome {
        match (proof, revision) {
            (Proof::FailingTest { code, .. }, Revision::Head) if code.contains("BUG") => {
                RunOutcome::Reproduced
            }
            (Proof::FailingTest { .. }, _) => RunOutcome::NotReproduced,
            _ => RunOutcome::Other("n/a".into()),
        }
    }
}

fn finding(
    file: &str,
    line: u32,
    category: &str,
    claim: &str,
    proof: serde_json::Value,
) -> serde_json::Value {
    json!({"id": "x", "category": category, "requirement_ref": null, "location": {"file": file, "start_line": line, "end_line": line + 1},
           "claim": claim, "expected_behaviour": "general correctness", "proof": proof})
}

fn input() -> ReviewInput {
    ReviewInput {
        spec: Spec {
            schema_version: SCHEMA_VERSION,
            run_id: "r".into(),
            bilingual: false,
            sources: vec![],
            requirements: vec![],
            contract: InterfaceContract::default(),
            non_goals: vec![],
            contradictions: vec![],
            flags: vec![],
            quarantined: vec![],
            notes: vec![],
        },
        diff: "diff".into(),
        context: String::new(),
        visible_tests: String::new(),
        prior_findings: "[]".into(),
        history_notes: "[]".into(),
        conventions: vec![],
        proof_guidance: None,
        repository_map: String::new(),
    }
}

#[tokio::test]
async fn tiers_from_proofs_agreement_and_debate() {
    let none = json!({"type": "None"});
    let proven = json!({"type": "FailingTest", "language": "python", "code": "# BUG\ndef test(): assert f() == 1"});
    let a = FakeLlm::new("model-a");
    a.on_role(
        Role::ReviewerA,
        &json!({"findings": [
            finding("src/a.py", 10, "correctness", "off by one", proven),
            finding("src/b.py", 5, "concurrency", "race on counter", none.clone()),
            finding("src/c.py", 1, "performance", "quadratic loop", none.clone()),
            finding("src/d.py", 7, "security", "path traversal", none.clone()),
        ]})
        .to_string(),
    );
    let b = FakeLlm::new("model-b");
    b.on_role(
        Role::ReviewerB,
        &json!({"findings": [
            finding("src/b.py", 6, "concurrency", "unsynchronised increment", none.clone()),
        ]})
        .to_string(),
    );
    // B is shown A's solo findings once: disagrees with one, unsure about the other.
    b.on_role(
        Role::ReviewerB,
        r#"{"position": "disagree", "argument": "the loop is bounded by 10 items"}"#,
    );
    b.on_role(
        Role::ReviewerB,
        r#"{"position": "unsure", "argument": "cannot tell from the diff"}"#,
    );
    let judge = FakeLlm::new("judge-model");
    judge.on_role(Role::Judge, r#"{"consistent": true, "reason": "ok"}"#);

    let tiers = debate(
        &input(),
        &Reviewers {
            a: &a,
            b: Some(&b),
            judge: Some(&judge),
        },
        &Runner,
        3,
    )
    .await
    .unwrap();
    let by_claim = |c: &str| {
        tiers
            .iter()
            .find(|t| t.members.iter().any(|m| m.finding.claim == c))
            .unwrap()
    };
    let off = by_claim("off by one");
    assert_eq!(off.tier, Tier::Proven);
    assert!(off.blocking && off.regression && off.proof.is_some());
    let race = by_claim("race on counter");
    assert_eq!(race.tier, Tier::Agreed, "both raised it");
    assert_eq!(race.members.len(), 2);
    assert!(!race.blocking);
    let perf = by_claim("quadratic loop");
    assert_eq!(perf.tier, Tier::Disputed);
    assert_eq!(
        perf.dispute.as_deref(),
        Some("the loop is bounded by 10 items")
    );
    assert_eq!(by_claim("path traversal").tier, Tier::SoloUnproven);
    assert_eq!(tiers[0].tier, Tier::Proven, "sorted by tier");
}
