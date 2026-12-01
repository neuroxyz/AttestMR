//! Verdict tracking and reviewer precision, so review gets quieter and
//! sharper on each repository.
//!
//! This crate reads step outputs and events as plain JSON rather than the
//! review and forge types, so the review and report code can depend on the
//! policies learned here without a dependency cycle.

pub mod capture;
pub mod verdict;

#[derive(Debug, thiserror::Error)]
pub enum LearnError {
    #[error(transparent)]
    Core(#[from] pg_core::CoreError),
    #[error("{0}")]
    Other(String),
}
