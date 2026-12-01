//! Replaying PROVEN proofs on the current head.
#![allow(clippy::unwrap_used, clippy::expect_used)] // Panicking is how a test fails.

use async_trait::async_trait;
use attestmr_review::debate::TieredFinding;
use attestmr_review::model::Proof;
use attestmr_review::replay::replay;
use attestmr_review::verify::{ProofRunner, Revision, RunOutcome};
use serde_json::json;

/// Proofs whose code mentions "STILL" still fail; the rest pass now.
struct Head;
#[async_trait]
impl ProofRunner for Head {
    async fn run(&self, proof: &Proof, revision: Revision) -> RunOutcome {
        assert!(matches!(revision, Revision::Head));
        match proof {
            Proof::FailingTest { code, .. } if code.contains("STILL") => RunOutcome::Reproduced,
            _ => RunOutcome::NotReproduced,
        }
    }
}

fn tier(id: &str, tier: &str, code: &str) -> TieredFinding {
    serde_json::from_value(json!({
        "id": id, "tier": tier, "category": "correctness", "regression": false, "dispute": null, "blocking": tier == "PROVEN",
        "proof": {"type": "FailingTest", "language": "python", "code": code},
        "members": [{"reviewer": "A", "verdict": {"verdict": "verified", "regression": false},
            "finding": {"id": "x", "category": "correctness", "requirement_ref": null, "location": {"file": "a.py", "start_line": 1, "end_line": 1},
                "claim": "c", "expected_behaviour": "e", "proof": {"type": "FailingTest", "language": "python", "code": code}}}]
    }))
    .unwrap()
}

#[tokio::test]
async fn only_proven_findings_are_replayed_and_fixes_are_recognised() {
    let tiers = vec![
        tier("RF-1", "PROVEN", "STILL broken"),
        tier("RF-2", "PROVEN", "fixed since"),
        tier("RF-3", "AGREED", "STILL"),
    ];
    let out = replay(&Head, &tiers, "abc123").await;
    let got: Vec<(&str, bool)> = out
        .iter()
        .map(|r| (r.finding.as_str(), r.still_failing))
        .collect();
    assert_eq!(got, vec![("RF-1", true), ("RF-2", false)]);
    assert!(out.iter().all(|r| r.head_sha == "abc123"));
}
