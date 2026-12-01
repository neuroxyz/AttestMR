use std::path::PathBuf;

use crate::run::{RunStatus, StepKind, StepStatus};

#[derive(Debug, thiserror::Error)]
pub enum CoreError {
    #[error("invalid configuration: {0}")]
    Config(String),
    #[error("{path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("database error: {0}")]
    Database(#[from] sqlx::Error),
    #[error("database migration failed: {0}")]
    Migrate(#[from] sqlx::migrate::MigrateError),
    #[error("unsupported database url {0:?}; expected sqlite:// or postgres://")]
    UnsupportedDatabase(String),
    #[error("run {0} not found")]
    RunNotFound(String),
    #[error("step {step} cannot go from {from} to {to}")]
    IllegalStepTransition {
        step: StepKind,
        from: StepStatus,
        to: StepStatus,
    },
    #[error("run cannot go from {from} to {to}")]
    IllegalRunTransition { from: RunStatus, to: RunStatus },
    #[error("step {0} is not waiting for a human")]
    NotWaitingForHuman(StepKind),
    #[error("no handler registered for step {0}")]
    NoHandler(StepKind),
    #[error("stored data is corrupt: {0}")]
    Corrupt(String),
    #[error("cannot resume a run that is {0}")]
    NotResumable(RunStatus),
}
