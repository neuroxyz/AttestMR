use attestmr_core::Role;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MessageRole {
    User,
    Assistant,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Message {
    pub role: MessageRole,
    pub content: String,
}

impl Message {
    pub fn user(content: impl Into<String>) -> Self {
        Self {
            role: MessageRole::User,
            content: content.into(),
        }
    }

    pub fn assistant(content: impl Into<String>) -> Self {
        Self {
            role: MessageRole::Assistant,
            content: content.into(),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct CompletionRequest {
    /// The pipeline role making the call; used for routing, fakes and cost reports.
    pub role: Role,
    pub system: Option<String>,
    pub messages: Vec<Message>,
    /// Overrides the provider's configured limit.
    pub max_output_tokens: Option<u32>,
    /// Set by the structured-output helper when the provider enforces schemas natively.
    pub json_schema: Option<serde_json::Value>,
}

impl CompletionRequest {
    pub fn new(role: Role) -> Self {
        Self {
            role,
            system: None,
            messages: Vec::new(),
            max_output_tokens: None,
            json_schema: None,
        }
    }

    pub fn system(mut self, system: impl Into<String>) -> Self {
        self.system = Some(system.into());
        self
    }

    pub fn user(mut self, content: impl Into<String>) -> Self {
        self.messages.push(Message::user(content));
        self
    }

    /// Stable hash of the prompt (system + messages), used to key scripted fakes
    /// and to spot identical prompts in the event log.
    pub fn prompt_hash(&self) -> String {
        let canonical = serde_json::json!({ "system": self.system, "messages": self.messages });
        hex::encode(Sha256::digest(canonical.to_string().as_bytes()))
    }

    /// Rough upper bound on input tokens. Three bytes per token over-counts English
    /// and roughly matches Bangla, where UTF-8 uses three bytes per character.
    pub fn estimated_input_tokens(&self) -> u64 {
        let bytes = self.system.as_ref().map_or(0, String::len)
            + self.messages.iter().map(|m| m.content.len()).sum::<usize>();
        (bytes as u64).div_ceil(3)
    }
}

/// Token counts normalised across providers: `input_tokens` never includes cache reads or writes.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Usage {
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cache_read_tokens: u64,
    pub cache_write_tokens: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StopReason {
    EndTurn,
    MaxTokens,
    Other(String),
}

#[derive(Debug, Clone, PartialEq)]
pub struct CompletionResponse {
    pub text: String,
    pub usage: Usage,
    /// The model that actually answered, as reported by the provider.
    pub model: String,
    pub stop: StopReason,
    /// What the provider itself says the call cost, when it says so (the
    /// Claude Code CLI does). Used when `[pricing]` has no entry for the model.
    pub reported_cost_usd: Option<f64>,
}
