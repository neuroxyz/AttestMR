//! LLM provider trait, provider implementations, structured output, prompt
//! hygiene and cost tracking.

pub mod anthropic;
pub mod claude_code;
pub mod cost;
pub mod embed;
pub mod error;
mod http;
pub mod hygiene;
pub mod openai;
pub mod provider;
pub mod registry;
pub mod structured;
pub mod types;

pub use cost::MeteredProvider;
pub use error::LlmError;
pub use hygiene::{strip_invisible, untrusted_block, DATA_POLICY};
pub use provider::LlmProvider;
pub use registry::Providers;
pub use structured::{complete_structured, Structured};
pub use types::{CompletionRequest, CompletionResponse, Message, MessageRole, StopReason, Usage};
