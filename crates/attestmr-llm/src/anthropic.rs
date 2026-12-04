//! Anthropic Messages API client (`POST /v1/messages`).

use std::time::Duration;

use async_trait::async_trait;
use attestmr_core::config::ProviderConfig;
use serde::Deserialize;
use serde_json::{json, Value};

use crate::error::LlmError;
use crate::http;
use crate::provider::LlmProvider;
use crate::types::{CompletionRequest, CompletionResponse, StopReason, Usage};

pub const DEFAULT_BASE_URL: &str = "https://api.anthropic.com";
/// API version sent when the config names none. This version rejects
/// `temperature`, `top_p` and `top_k`, so this client never sends them.
pub const DEFAULT_API_VERSION: &str = "2026-10-21";

#[derive(Debug, Clone)]
pub struct AnthropicProvider {
    name: String,
    model: String,
    base_url: String,
    api_key: String,
    api_version: String,
    workspace_id: Option<String>,
    max_output_tokens: u32,
    max_retries: u32,
    retry_base: Duration,
    native_structured_output: bool,
    client: reqwest::Client,
}

impl AnthropicProvider {
    pub fn from_config(
        name: &str,
        config: &ProviderConfig,
        api_key: String,
    ) -> Result<Self, LlmError> {
        let options = config.anthropic.clone().unwrap_or_default();
        Ok(Self {
            name: name.to_owned(),
            model: config.model.clone(),
            base_url: config
                .base_url
                .clone()
                .unwrap_or_else(|| DEFAULT_BASE_URL.to_owned())
                .trim_end_matches('/')
                .to_owned(),
            api_key,
            api_version: options
                .api_version
                .unwrap_or_else(|| DEFAULT_API_VERSION.to_owned()),
            workspace_id: options.workspace_id,
            max_output_tokens: config.max_output_tokens,
            max_retries: config.max_retries,
            retry_base: Duration::from_secs(1),
            native_structured_output: config.native_structured_output,
            client: http::client(config.timeout_secs)?,
        })
    }

    /// Shortens retry waits; for tests against a local mock server.
    pub fn with_retry_base(mut self, base: Duration) -> Self {
        self.retry_base = base;
        self
    }

    fn body(&self, req: &CompletionRequest) -> Value {
        let mut body = json!({
            "model": self.model,
            "max_tokens": req.max_output_tokens.unwrap_or(self.max_output_tokens),
            "messages": req.messages,
        });
        if let Some(system) = &req.system {
            body["system"] = json!(system);
        }
        if let Some(schema) = &req.json_schema {
            body["output_config"] =
                json!({ "format": { "type": "json_schema", "schema": schema } });
        }
        body
    }
}

#[derive(Deserialize)]
struct ApiResponse {
    model: String,
    content: Vec<ContentBlock>,
    stop_reason: Option<String>,
    usage: ApiUsage,
}

#[derive(Deserialize)]
struct ContentBlock {
    #[serde(rename = "type")]
    kind: String,
    #[serde(default)]
    text: Option<String>,
}

#[derive(Deserialize)]
struct ApiUsage {
    #[serde(default)]
    input_tokens: Option<u64>,
    output_tokens: u64,
    #[serde(default)]
    cache_creation_input_tokens: Option<u64>,
    #[serde(default)]
    cache_read_input_tokens: Option<u64>,
}

#[derive(Deserialize)]
struct ApiErrorBody {
    error: ApiErrorDetail,
}

#[derive(Deserialize)]
struct ApiErrorDetail {
    #[serde(rename = "type")]
    kind: String,
    message: String,
}

#[async_trait]
impl LlmProvider for AnthropicProvider {
    fn name(&self) -> &str {
        &self.name
    }

    fn model(&self) -> &str {
        &self.model
    }

    fn native_structured_output(&self) -> bool {
        self.native_structured_output
    }

    fn default_max_output_tokens(&self) -> u32 {
        self.max_output_tokens
    }

    async fn complete(&self, req: &CompletionRequest) -> Result<CompletionResponse, LlmError> {
        let url = format!("{}/v1/messages", self.base_url);
        let body = self.body(req);
        let resp = http::send_with_retries(&self.name, self.max_retries, self.retry_base, || {
            let mut builder = self
                .client
                .post(&url)
                .bearer_auth(&self.api_key)
                .header("anthropic-version", &self.api_version)
                .json(&body);
            if let Some(ws) = &self.workspace_id {
                builder = builder.header("anthropic-workspace-id", ws);
            }
            builder
        })
        .await?;

        let status = resp.status();
        if !status.is_success() {
            let raw = http::error_body(resp).await;
            let (kind, message) = match serde_json::from_str::<ApiErrorBody>(&raw) {
                Ok(b) => (b.error.kind, b.error.message),
                Err(_) => ("unknown".to_owned(), raw),
            };
            return Err(LlmError::Http {
                provider: self.name.clone(),
                status: status.as_u16(),
                kind,
                message,
            });
        }

        let api: ApiResponse = resp.json().await.map_err(|e| LlmError::Decode {
            provider: self.name.clone(),
            message: e.to_string(),
        })?;
        let text: String = api
            .content
            .iter()
            .filter(|b| b.kind == "text")
            .filter_map(|b| b.text.as_deref())
            .collect();
        let stop = match api.stop_reason.as_deref() {
            Some("end_turn") | Some("stop_sequence") => StopReason::EndTurn,
            Some("max_tokens") => StopReason::MaxTokens,
            Some("refusal") => {
                return Err(LlmError::Refused {
                    provider: self.name.clone(),
                    message: text,
                })
            }
            Some("model_context_window_exceeded") => {
                return Err(LlmError::ContextExceeded {
                    provider: self.name.clone(),
                })
            }
            Some(other) => StopReason::Other(other.to_owned()),
            None => StopReason::Other("none".to_owned()),
        };
        Ok(CompletionResponse {
            text,
            usage: Usage {
                input_tokens: api.usage.input_tokens.unwrap_or(0),
                output_tokens: api.usage.output_tokens,
                cache_read_tokens: api.usage.cache_read_input_tokens.unwrap_or(0),
                cache_write_tokens: api.usage.cache_creation_input_tokens.unwrap_or(0),
            },
            model: api.model,
            stop,
            reported_cost_usd: None,
        })
    }
}
