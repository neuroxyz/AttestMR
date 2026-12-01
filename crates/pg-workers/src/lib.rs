//! Coder workers. ProofGate does not implement a coding agent: it drives
//! existing agent CLIs headless inside the sandbox, one git worktree per run.

pub mod adapters;
pub mod error;
pub mod guardrails;
pub mod step;
pub mod task;
pub mod worker;
pub mod worktree;

pub use error::WorkerError;
pub use task::Task;
pub use worker::{
    AgentReport, CoderWorker, Invocation, InvocationContext, Prepared, Worker, WorkerResult,
};
pub use worktree::{commit_message, Change, ChangeKind, Worktree};
