use async_trait::async_trait;

use crate::error::LlmError;
use crate::types::{CompletionRequest, CompletionResponse};

#[async_trait]
pub trait LlmProvider: Send + Sync {
    /// Configured provider name, shown in reports.
    fn name(&self) -> &str;
    /// Configured model id.
    fn model(&self) -> &str;
    /// Whether the provider can enforce a JSON schema itself.
    fn native_structured_output(&self) -> bool {
        false
    }
    /// Output limit used when the request sets none.
    fn default_max_output_tokens(&self) -> u32;
    async fn complete(&self, request: &CompletionRequest) -> Result<CompletionResponse, LlmError>;
}
