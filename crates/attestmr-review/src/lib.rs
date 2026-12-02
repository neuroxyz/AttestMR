//! Blind reviewers, proof verification, debate and the behaviour summary.

pub mod canary;
pub mod claims;
pub mod debate;
pub mod incremental;
pub mod inputs;
pub mod model;
pub mod native_proof;
pub mod replay;
pub mod step;
pub mod summary;
pub mod verify;

pub use inputs::{check_reviewer_independence, render, ReviewInput};
pub use model::{Category, Proof, ReviewFinding, ReviewOutput};
