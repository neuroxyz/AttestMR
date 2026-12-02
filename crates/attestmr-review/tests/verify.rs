//! Proof verification with a scripted runner and scripted models.
#![allow(clippy::unwrap_used, clippy::expect_used)] // Panicking is how a test fails.

use std::collections::BTreeMap;
use std::sync::Mutex;

use async_trait::async_trait;
use attestmr_core::Role;
use attestmr_review::model::{Category, Location, Proof, ReviewFinding};
use attestmr_review::verify::{verify, ProofRunner, Revision, RunOutcome, Verdict, VerifyContext};
use attestmr_spec::spec::SCHEMA_VERSION;
use attestmr_spec::{Criterion, InterfaceContract, Priority, Requirement, SourceLanguage, Spec};
use attestmr_testkit::FakeLlm;

/// Outcomes per proof marker: the first line of the test code, then per revision a queue.
#[derive(Default)]
struct Scripted {
    head: Mutex<BTreeMap<String, Vec<RunOutcome>>>,
    base: BTreeMap<String, RunOutcome>,
}

#[async_trait]
impl ProofRunner for Scripted {
    async fn run(&self, proof: &Proof, revision: Revision) -> RunOutcome {
        let Proof::FailingTest { code, .. } = proof else {
            return RunOutcome::Other("unexpected".into());
        };
        let marker = code.lines().next().unwrap_or("").to_owned();
        match revision {
            Revision::Head => {
                let mut h = self.head.lock().unwrap();
                let q = h.get_mut(&marker).unwrap();
                if q.len() > 1 {
                    q.remove(0)
                } else {
                    q[0].clone()
                }
            }
            Revision::Base => self
                .base
                .get(&marker)
                .cloned()
                .unwrap_or(RunOutcome::Reproduced),
        }
    }
}

fn spec() -> Spec {
    Spec {
        schema_version: SCHEMA_VERSION,
        run_id: "r".into(),
        bilingual: false,
        sources: vec![],
        requirements: vec![Requirement {
            id: "REQ-001".into(),
            title_en: "Gold discount".into(),
            title_bn: None,
            statement: "Gold members get 20% off.".into(),
            acceptance_criteria: vec![Criterion {
                given: "a gold member".into(),
                when: "buying for 100".into(),
                then: "they pay 80".into(),
            }],
            priority: Priority::Must,
            source_refs: vec![],
            source_language: SourceLanguage::En,
            open_questions: vec![],
        }],
        contract: InterfaceContract::default(),
        non_goals: vec![],
        contradictions: vec![],
        flags: vec![],
        quarantined: vec![],
        notes: vec![],
    }
}

fn finding(marker: &str) -> ReviewFinding {
    ReviewFinding {
        id: "F1".into(),
        category: Category::Correctness,
        requirement_ref: Some("REQ-001".into()),
        location: Location {
            file: "src/pricing.py".into(),
            start_line: 3,
            end_line: 4,
        },
        claim: "Gold discount is 10% instead of 20%.".into(),
        expected_behaviour: "REQ-001: gold pays 80 for 100".into(),
        proof: Proof::FailingTest {
            language: "python".into(),
            code: format!("{marker}\ndef test_x():\n    assert price(100, 'GOLD') == 80\n"),
            path: None,
        },
    }
}

fn judge(consistent: bool) -> FakeLlm {
    let j = FakeLlm::new("judge");
    j.on_role(Role::Judge, &serde_json::json!({"consistent": consistent, "reason": if consistent { "matches REQ-001" } else { "REQ-001 says 80, proof expects 85" }}).to_string());
    j
}

fn runner(entries: &[(&str, Vec<RunOutcome>, RunOutcome)]) -> Scripted {
    Scripted {
        head: Mutex::new(
            entries
                .iter()
                .map(|(m, h, _)| (m.to_string(), h.clone()))
                .collect(),
        ),
        base: entries
            .iter()
            .map(|(m, _, b)| (m.to_string(), b.clone()))
            .collect(),
    }
}

#[tokio::test]
async fn valid_regression_proof_is_verified() {
    let r = runner(&[(
        "# ok",
        vec![RunOutcome::Reproduced],
        RunOutcome::NotReproduced,
    )]);
    let j = judge(true);
    let s = spec();
    let ctx = VerifyContext {
        runner: &r,
        judge: Some(&j),
        author: None,
        author_role: Role::ReviewerA,
        spec: &s,
        runs: 3,
    };
    assert_eq!(
        verify(&finding("# ok"), &ctx).await.0,
        Verdict::Verified { regression: true }
    );
}

#[tokio::test]
async fn import_error_gets_one_repair_then_verifies() {
    let r = runner(&[
        (
            "# broken",
            vec![RunOutcome::ImportError("No module named 'pricng'".into())],
            RunOutcome::Reproduced,
        ),
        (
            "# fixed",
            vec![RunOutcome::Reproduced],
            RunOutcome::Reproduced,
        ),
    ]);
    let author = FakeLlm::new("reviewer");
    let fixed = finding("# fixed").proof;
    author.on_role(
        Role::ReviewerA,
        &serde_json::json!({"proof": fixed}).to_string(),
    );
    let j = judge(true);
    let s = spec();
    let ctx = VerifyContext {
        runner: &r,
        judge: Some(&j),
        author: Some(&author),
        author_role: Role::ReviewerA,
        spec: &s,
        runs: 3,
    };
    let (verdict, proof) = verify(&finding("# broken"), &ctx).await;
    assert_eq!(
        verdict,
        Verdict::Verified { regression: false },
        "fails on base too: a pre-existing bug, not a regression"
    );
    assert_eq!(proof, fixed);
    assert!(author.calls()[0].messages[0]
        .content
        .contains("No module named"));
}

#[tokio::test]
async fn invalid_after_repair_is_dropped() {
    let r = runner(&[
        (
            "# broken",
            vec![RunOutcome::SyntaxError("invalid syntax".into())],
            RunOutcome::Reproduced,
        ),
        (
            "# still",
            vec![RunOutcome::MissingFixture("fixture 'db' not found".into())],
            RunOutcome::Reproduced,
        ),
    ]);
    let author = FakeLlm::new("reviewer");
    author.on_role(
        Role::ReviewerA,
        &serde_json::json!({"proof": finding("# still").proof}).to_string(),
    );
    let s = spec();
    let ctx = VerifyContext {
        runner: &r,
        judge: None,
        author: Some(&author),
        author_role: Role::ReviewerA,
        spec: &s,
        runs: 3,
    };
    assert!(
        matches!(verify(&finding("# broken"), &ctx).await.0, Verdict::Invalid { reason } if reason.contains("missing fixture"))
    );
    assert_eq!(author.calls().len(), 1, "exactly one repair attempt");
}

#[tokio::test]
async fn flaky_proof_is_rejected() {
    let r = runner(&[(
        "# flaky",
        vec![
            RunOutcome::Reproduced,
            RunOutcome::NotReproduced,
            RunOutcome::Reproduced,
        ],
        RunOutcome::NotReproduced,
    )]);
    let s = spec();
    let ctx = VerifyContext {
        runner: &r,
        judge: None,
        author: None,
        author_role: Role::ReviewerA,
        spec: &s,
        runs: 3,
    };
    assert_eq!(verify(&finding("# flaky"), &ctx).await.0, Verdict::Flaky);
}

#[tokio::test]
async fn wrong_expectation_is_rejected_by_the_judge() {
    let r = runner(&[(
        "# wrong",
        vec![RunOutcome::Reproduced],
        RunOutcome::Reproduced,
    )]);
    let j = judge(false);
    let s = spec();
    let ctx = VerifyContext {
        runner: &r,
        judge: Some(&j),
        author: None,
        author_role: Role::ReviewerA,
        spec: &s,
        runs: 3,
    };
    assert!(
        matches!(verify(&finding("# wrong"), &ctx).await.0, Verdict::WrongExpectation { reason } if reason.contains("85"))
    );
    assert!(
        j.calls()[0].messages[0]
            .content
            .contains("Gold members get 20% off."),
        "the judge sees the cited requirement"
    );
}

#[tokio::test]
async fn proofless_findings_are_unproven() {
    let r = runner(&[]);
    let s = spec();
    let ctx = VerifyContext {
        runner: &r,
        judge: None,
        author: None,
        author_role: Role::ReviewerA,
        spec: &s,
        runs: 3,
    };
    let mut f = finding("# x");
    f.category = Category::Maintainability;
    f.proof = Proof::None;
    assert_eq!(verify(&f, &ctx).await.0, Verdict::Unproven);
}
