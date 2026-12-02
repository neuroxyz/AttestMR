//! Visible tests and coverage, and mutation testing of changed lines.

pub mod api_proof;
pub mod builtin_mutation;
pub mod cheat_step;
pub mod coverage;
pub mod csharp_harness;
pub mod dart_harness;
pub mod equivalence;
pub mod flaky;
pub mod go_harness;
pub mod java_harness;
pub mod migration_proof;
pub mod mutation;
pub mod mutation_step;
pub mod perf;
pub mod php_harness;
pub mod related_tests;
pub mod risk_step;
pub mod ruby_harness;
pub mod rust_harness;
pub mod step;
pub mod swift_harness;
pub mod visible;

#[derive(Debug, thiserror::Error)]
pub enum QualityError {
    #[error("sandbox error: {0}")]
    Sandbox(#[from] attestmr_sandbox::SandboxError),
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("{0}")]
    Config(String),
}
