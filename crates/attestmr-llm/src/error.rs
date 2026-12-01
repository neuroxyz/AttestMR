use attestmr_core::BudgetExceeded;

#[derive(Debug, thiserror::Error)]
pub enum LlmError {
    #[error("{provider}: HTTP {status} {kind}: {message}")]
    Http {
        provider: String,
        status: u16,
        kind: String,
        message: String,
    },
    #[error("{provider}: request failed: {message}")]
    Transport { provider: String, message: String },
    #[error("{provider}: unexpected response: {message}")]
    Decode { provider: String, message: String },
    #[error("{provider}: the model refused: {message}")]
    Refused { provider: String, message: String },
    #[error("{provider}: the prompt does not fit the model's context window")]
    ContextExceeded { provider: String },
    #[error("environment variable {0} with the API key is not set")]
    MissingApiKey(String),
    #[error("no provider is configured for role {0}")]
    NoProviderForRole(attestmr_core::Role),
    #[error("structured output still invalid after {attempts} attempts: {last_error}")]
    StructuredOutput { attempts: u32, last_error: String },
    #[error(transparent)]
    Budget(#[from] BudgetExceeded),
    #[error(transparent)]
    Core(#[from] attestmr_core::CoreError),
}

impl From<attestmr_core::ledger::LedgerError> for LlmError {
    fn from(e: attestmr_core::ledger::LedgerError) -> Self {
        match e {
            attestmr_core::ledger::LedgerError::Budget(b) => LlmError::Budget(b),
            attestmr_core::ledger::LedgerError::Store(c) => LlmError::Core(c),
        }
    }
}

impl From<LlmError> for attestmr_core::StepError {
    fn from(e: LlmError) -> Self {
        match e {
            LlmError::Budget(b) => attestmr_core::StepError::Budget(b),
            LlmError::Core(c) => attestmr_core::StepError::Core(c),
            other => attestmr_core::StepError::Failed(other.to_string()),
        }
    }
}
