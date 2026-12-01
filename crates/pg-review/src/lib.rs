//! Blind reviewers, proof verification and debate.

pub mod inputs;
pub mod model;

pub use inputs::{check_reviewer_independence, render, ReviewInput};
pub use model::{Category, Proof, ReviewFinding, ReviewOutput};
