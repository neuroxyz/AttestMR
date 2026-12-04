//! OpenAI-compatible chat completions client (`POST {base}/chat/completions`).
//! Covers OpenAI, vLLM, Ollama, LM Studio and OpenRouter.

use std::time::Duration;

use async_trait::async_trait;
use attestmr_core::config::{
    MaxTokensField, OpenAiOptions, ProviderConfig, ResponseFormat, SystemRole,
};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::error::LlmError;
use crate::http;
use crate::provider::LlmProvider;
use crate::types::{CompletionRequest, CompletionResponse, StopReason, Usage};

pub const DEFAULT_BASE_URL: &str = "https://api.openai.com/v1";

#[derive(Debug, Clone)]
pub struct OpenAiCompatibleProvider {
    name: String,
    model: String,
    base_url: String,
    /// Local servers usually need no key.
    api_key: Option<String>,
    options: OpenAiOptions,
    max_output_tokens: u32,
    max_retries: u32,
    retry_base: Duration,
    native_structured_output: bool,
    response_format: ResponseFormat,
    max_tokens_field: MaxTokensField,
    client: reqwest::Client,
}

impl OpenAiCompatibleProvider {
    pub fn from_config(
        name: &str,
        config: &ProviderConfig,
        api_key: Option<String>,
    ) -> Result<Self, LlmError> {
        Ok(Self {
            name: name.to_owned(),
            model: config.model.clone(),
            base_url: config
                .effective_base_url()
                .unwrap_or_else(|| DEFAULT_BASE_URL.to_owned())
                .trim_end_matches('/')
                .to_owned(),
            api_key,
            options: config.openai.clone().unwrap_or_default(),
            max_output_tokens: config.max_output_tokens,
            max_retries: config.max_retries,
            retry_base: Duration::from_secs(1),
            native_structured_output: config.effective_response_format() != ResponseFormat::Prompt,
            response_format: config.effective_response_format(),
            max_tokens_field: config.effective_max_tokens_field(),
            client: http::client(config.timeout_secs)?,
        })
    }

    pub fn with_retry_base(mut self, base: Duration) -> Self {
        self.retry_base = base;
        self
    }

    fn body(&self, req: &CompletionRequest) -> Value {
        let mut messages = Vec::with_capacity(req.messages.len() + 1);
        if let Some(system) = &req.system {
            let role = match self.options.system_role {
                SystemRole::System => "system",
                SystemRole::Developer => "developer",
            };
            messages.push(json!({ "role": role, "content": system }));
        }
        for m in &req.messages {
            messages.push(json!({ "role": m.role, "content": m.content }));
        }
        let limit_field = match self.max_tokens_field {
            MaxTokensField::MaxCompletionTokens => "max_completion_tokens",
            MaxTokensField::MaxTokens => "max_tokens",
        };
        let mut body = json!({ "model": self.model, "messages": messages });
        body[limit_field] = json!(req.max_output_tokens.unwrap_or(self.max_output_tokens));
        if let Some(t) = self.options.temperature {
            body["temperature"] = json!(t);
        }
        if let Some(seed) = self.options.seed {
            body["seed"] = json!(seed);
        }
        if let Some(schema) = &req.json_schema {
            match self.response_format {
                ResponseFormat::JsonSchema => {
                    body["response_format"] = json!({
                        "type": "json_schema",
                        "json_schema": { "name": "attestmr_output", "schema": schema, "strict": false }
                    });
                }
                // The schema is already in the system prompt.
                ResponseFormat::JsonObject => {
                    body["response_format"] = json!({ "type": "json_object" })
                }
                ResponseFormat::Prompt => {}
            }
        }
        body
    }
}

#[derive(Deserialize)]
struct ApiResponse {
    #[serde(default)]
    model: Option<String>,
    choices: Vec<Choice>,
    #[serde(default)]
    usage: Option<ApiUsage>,
}

#[derive(Deserialize)]
struct Choice {
    message: ChoiceMessage,
    #[serde(default)]
    finish_reason: Option<String>,
}

#[derive(Deserialize)]
struct ChoiceMessage {
    #[serde(default)]
    content: Option<String>,
    #[serde(default)]
    refusal: Option<String>,
}

#[derive(Deserialize)]
struct ApiUsage {
    #[serde(default)]
    prompt_tokens: u64,
    #[serde(default)]
    completion_tokens: u64,
    #[serde(default)]
    prompt_tokens_details: Option<PromptDetails>,
}

#[derive(Deserialize)]
struct PromptDetails {
    #[serde(default)]
    cached_tokens: u64,
}

#[derive(Deserialize)]
struct ApiErrorBody {
    error: ApiErrorDetail,
}

#[derive(Deserialize)]
struct ApiErrorDetail {
    #[serde(default)]
    message: String,
    #[serde(rename = "type", default)]
    kind: Option<String>,
    #[serde(default)]
    code: Option<Value>,
}

#[async_trait]
impl LlmProvider for OpenAiCompatibleProvider {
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
        let url = format!("{}/chat/completions", self.base_url);
        let body = self.body(req);
        let resp = http::send_with_retries(&self.name, self.max_retries, self.retry_base, || {
            let builder = self.client.post(&url).json(&body);
            match &self.api_key {
                Some(key) => builder.bearer_auth(key),
                None => builder,
            }
        })
        .await?;

        let status = resp.status();
        if !status.is_success() {
            let raw = http::error_body(resp).await;
            let (kind, message) = match serde_json::from_str::<ApiErrorBody>(&raw) {
                Ok(b) => {
                    let kind = b
                        .error
                        .kind
                        .or_else(|| b.error.code.map(|c| c.to_string()))
                        .unwrap_or_else(|| "error".to_owned());
                    (kind, b.error.message)
                }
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
        let choice = api
            .choices
            .into_iter()
            .next()
            .ok_or_else(|| LlmError::Decode {
                provider: self.name.clone(),
                message: "response has no choices".to_owned(),
            })?;
        if let Some(refusal) = choice.message.refusal.filter(|r| !r.is_empty()) {
            return Err(LlmError::Refused {
                provider: self.name.clone(),
                message: refusal,
            });
        }
        let stop = match choice.finish_reason.as_deref() {
            Some("stop") => StopReason::EndTurn,
            Some("length") => StopReason::MaxTokens,
            Some("content_filter") => {
                return Err(LlmError::Refused {
                    provider: self.name.clone(),
                    message: "content filter".to_owned(),
                })
            }
            Some(other) => StopReason::Other(other.to_owned()),
            None => StopReason::Other("none".to_owned()),
        };
        let usage = api.usage.map_or(Usage::default(), |u| {
            let cached = u.prompt_tokens_details.map_or(0, |d| d.cached_tokens);
            Usage {
                // OpenAI counts cached tokens inside prompt_tokens; separate them so
                // they can be priced at the cache rate.
                input_tokens: u.prompt_tokens.saturating_sub(cached),
                output_tokens: u.completion_tokens,
                cache_read_tokens: cached,
                cache_write_tokens: 0,
            }
        });
        Ok(CompletionResponse {
            text: choice.message.content.unwrap_or_default(),
            usage,
            model: api.model.unwrap_or_else(|| self.model.clone()),
            stop,
            reported_cost_usd: None,
        })
    }
}
