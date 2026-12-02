//! Verdict tracking and reviewer precision, so review gets quieter and
//! sharper on each repository.
//!
//! This crate reads step outputs and events as plain JSON rather than the
//! review and forge types, so the review and report code can depend on the
//! policies learned here without a dependency cycle.

pub mod capture;
pub mod conventions;
pub mod incidents;
pub mod policy;
pub mod precision;
pub mod stats;
pub mod verdict;

use attestmr_core::config::LearnPolicy;
use attestmr_core::Store;

/// Policy learned from every verdict on `repo`'s runs.
pub async fn current_policy(
    store: &Store,
    repo: &str,
    cfg: &LearnPolicy,
) -> Result<policy::LearnedPolicy, LearnError> {
    let verdicts: Vec<verdict::VerdictRecord> = capture::repo_verdicts(store, repo)
        .await?
        .into_iter()
        .map(|(_, v)| v)
        .collect();
    Ok(policy::derive(&verdicts, cfg))
}

#[derive(Debug, thiserror::Error)]
pub enum LearnError {
    #[error(transparent)]
    Core(#[from] attestmr_core::CoreError),
    #[error("{0}")]
    Other(String),
}
