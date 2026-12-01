//! Security scanners, package checks, triage and the security gate.

pub mod finding;
pub mod gate;
pub mod manifests;
pub mod packages;
pub mod parsers;
pub mod popular;
pub mod registry;
pub mod sarif;
pub mod scanners;
pub mod step;
pub mod triage;
pub mod typosquat;

pub use finding::{Finding, Severity, Status, ToolRun, Triage};

#[derive(Debug, thiserror::Error)]
pub enum SecurityError {
    #[error("sandbox error: {0}")]
    Sandbox(#[from] attestmr_sandbox::SandboxError),
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("{0}")]
    Config(String),
    #[error("cannot parse scanner output: {0}")]
    Parse(String),
}
