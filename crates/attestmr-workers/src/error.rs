#[derive(Debug, thiserror::Error)]
pub enum WorkerError {
    #[error("git {command} failed: {message}")]
    Git { command: String, message: String },
    #[error("sandbox error: {0}")]
    Sandbox(#[from] attestmr_sandbox::SandboxError),
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("{0}")]
    Config(String),
    #[error(
        "the worktree's .git pointer was modified; all changes from this attempt were discarded"
    )]
    GitTampered,
}
