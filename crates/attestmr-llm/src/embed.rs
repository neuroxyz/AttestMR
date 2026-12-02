//! Text embeddings through an OpenAI-compatible `POST {base}/embeddings`,
//! which OpenAI, Gemini's compatibility endpoint, Ollama, vLLM and LM Studio
//! all serve.

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use attestmr_core::config::Config;
use attestmr_core::Redactor;
use serde_json::{json, Value};

use crate::error::LlmError;
use crate::http;
use crate::openai::DEFAULT_BASE_URL;

#[async_trait]
pub trait Embedder: Send + Sync {
    fn model(&self) -> &str;
    /// One vector per text, in order.
    async fn embed(&self, texts: &[String]) -> Result<Vec<Vec<f32>>, LlmError>;
}

pub struct OpenAiEmbedder {
    name: String,
    model: String,
    base_url: String,
    api_key: Option<String>,
    batch: usize,
    max_retries: u32,
    retry_base: Duration,
    redactor: Redactor,
    client: reqwest::Client,
}

impl OpenAiEmbedder {
    pub fn with_retry_base(mut self, base: Duration) -> Self {
        self.retry_base = base;
        self
    }

    async fn batch(&self, texts: &[String]) -> Result<Vec<Vec<f32>>, LlmError> {
        let url = format!("{}/embeddings", self.base_url);
        // Registered secrets are kept out of what leaves the machine.
        let input: Vec<String> = texts.iter().map(|t| self.redactor.redact_str(t)).collect();
        let body = json!({ "model": self.model, "input": input });
        let resp = http::send_with_retries(&self.name, self.max_retries, self.retry_base, || {
            let b = self.client.post(&url).json(&body);
            match &self.api_key {
                Some(k) => b.bearer_auth(k),
                None => b,
            }
        })
        .await?;
        let status = resp.status();
        if !status.is_success() {
            return Err(LlmError::Http {
                provider: self.name.clone(),
                status: status.as_u16(),
                kind: "embeddings".into(),
                message: http::error_body(resp).await,
            });
        }
        let decode = |message: String| LlmError::Decode {
            provider: self.name.clone(),
            message,
        };
        let v: Value = resp
            .json()
            .await
            .map_err(|e| decode(e.without_url().to_string()))?;
        let mut rows: Vec<(usize, Vec<f32>)> = v["data"]
            .as_array()
            .ok_or_else(|| decode("no data array".into()))?
            .iter()
            .enumerate()
            .map(|(i, d)| {
                let index = d["index"].as_u64().map_or(i, |x| x as usize);
                let vector = d["embedding"]
                    .as_array()
                    .map(|a| {
                        a.iter()
                            .filter_map(Value::as_f64)
                            .map(|x| x as f32)
                            .collect()
                    })
                    .unwrap_or_default();
                (index, vector)
            })
            .collect();
        rows.sort_by_key(|(i, _)| *i);
        if rows.len() != texts.len() || rows.iter().any(|(_, v)| v.is_empty()) {
            return Err(decode(format!(
                "{} embedding(s) for {} text(s)",
                rows.len(),
                texts.len()
            )));
        }
        Ok(rows.into_iter().map(|(_, v)| v).collect())
    }
}

#[async_trait]
impl Embedder for OpenAiEmbedder {
    fn model(&self) -> &str {
        &self.model
    }

    async fn embed(&self, texts: &[String]) -> Result<Vec<Vec<f32>>, LlmError> {
        let mut out = Vec::with_capacity(texts.len());
        for chunk in texts.chunks(self.batch) {
            out.extend(self.batch(chunk).await?);
        }
        Ok(out)
    }
}

/// The configured embedder, or `None` when `[memory.embeddings]` is not set.
pub fn from_config(
    config: &Config,
    redactor: &Redactor,
) -> Result<Option<Arc<dyn Embedder>>, LlmError> {
    from_config_with_env(config, redactor, |n| std::env::var(n).ok())
}

pub fn from_config_with_env(
    config: &Config,
    redactor: &Redactor,
    env: impl Fn(&str) -> Option<String>,
) -> Result<Option<Arc<dyn Embedder>>, LlmError> {
    let Some(e) = &config.memory.embeddings else {
        return Ok(None);
    };
    let Some(pc) = config.providers.get(&e.provider) else {
        return Err(LlmError::MissingApiKey(format!(
            "[providers.{}] for memory.embeddings",
            e.provider
        )));
    };
    let api_key = match pc.effective_api_key_env() {
        Some(var) => {
            let key = env(&var)
                .filter(|k| !k.is_empty())
                .ok_or(LlmError::MissingApiKey(var))?;
            redactor.register(key.clone());
            Some(key)
        }
        None => None,
    };
    Ok(Some(Arc::new(OpenAiEmbedder {
        name: e.provider.clone(),
        model: e.model.clone(),
        base_url: pc
            .effective_base_url()
            .unwrap_or_else(|| DEFAULT_BASE_URL.to_owned())
            .trim_end_matches('/')
            .to_owned(),
        api_key,
        batch: e.batch.max(1),
        max_retries: pc.max_retries,
        retry_base: Duration::from_secs(1),
        redactor: redactor.clone(),
        client: http::client(pc.timeout_secs)?,
    })))
}
