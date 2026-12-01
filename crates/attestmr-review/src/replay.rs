//! Re-running PROVEN findings' proofs against the branch as it is now, so a
//! finding fixed after the review (for example by a person's own push) stops
//! blocking, and one that is still there keeps blocking with fresh evidence.

use serde::{Deserialize, Serialize};

use crate::debate::{Tier, TieredFinding};
use crate::model::Proof;
use crate::verify::{ProofRunner, Revision, RunOutcome};

pub const REPLAY_EVENT: &str = "review.replay";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Replayed {
    pub finding: String,
    /// Commit the proof ran against.
    pub head_sha: String,
    pub outcome: RunOutcome,
    /// The defect is still shown: the proof fails as it did at review time.
    pub still_failing: bool,
}

/// The proof a PROVEN finding was verified with.
pub fn proof_of(t: &TieredFinding) -> Option<Proof> {
    t.proof
        .clone()
        .or_else(|| t.members.first().map(|m| m.finding.proof.clone()))
        .filter(|p| !matches!(p, Proof::None))
}

pub async fn replay(
    runner: &dyn ProofRunner,
    tiers: &[TieredFinding],
    head_sha: &str,
) -> Vec<Replayed> {
    let mut out = Vec::new();
    for t in tiers.iter().filter(|t| t.tier == Tier::Proven) {
        let Some(proof) = proof_of(t) else { continue };
        let outcome = runner.run(&proof, Revision::Head).await;
        out.push(Replayed {
            finding: t.id.clone(),
            head_sha: head_sha.to_owned(),
            still_failing: outcome == RunOutcome::Reproduced,
            outcome,
        });
    }
    out
}
