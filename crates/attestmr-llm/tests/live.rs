//! Calls real provider APIs. Run with:
//! `ATTESTMR_LIVE=1 ANTHROPIC_API_KEY=... cargo test -p attestmr-llm --features live --test live`
//! Optional: ATTESTMR_LIVE_ANTHROPIC_MODEL, OPENAI_API_KEY with ATTESTMR_LIVE_OPENAI_MODEL.
#![cfg(feature = "live")]
#![allow(clippy::unwrap_used, clippy::expect_used)] // Panicking is how a test fails.

use attestmr_core::config::{ProviderConfig, ProviderKind};
use attestmr_core::Role;
use attestmr_llm::anthropic::AnthropicProvider;
use attestmr_llm::openai::OpenAiCompatibleProvider;
use attestmr_llm::{complete_structured, CompletionRequest};
use schemars::JsonSchema;
use serde::Deserialize;

#[derive(Debug, Deserialize, JsonSchema)]
struct Sum {
    total: i64,
}

fn enabled(key_var: &str) -> Option<String> {
    if std::env::var("ATTESTMR_LIVE").ok().as_deref() != Some("1") {
        eprintln!("skipping: ATTESTMR_LIVE=1 not set");
        return None;
    }
    std::env::var(key_var).ok().filter(|k| !k.is_empty())
}

fn cfg(kind: ProviderKind, model: String) -> ProviderConfig {
    ProviderConfig {
        kind,
        model,
        roles: vec![Role::Triage],
        base_url: None,
        api_key_env: None,
        max_output_tokens: 200,
        timeout_secs: 60,
        max_retries: 2,
        native_structured_output: false,
        anthropic: None,
        openai: None,
    }
}

fn request() -> CompletionRequest {
    CompletionRequest::new(Role::Triage).user("Add 2 and 3.")
}

#[tokio::test]
async fn anthropic_structured() {
    let Some(key) = enabled("ANTHROPIC_API_KEY") else {
        return;
    };
    let model = std::env::var("ATTESTMR_LIVE_ANTHROPIC_MODEL")
        .unwrap_or_else(|_| "claude-haiku-5-5".into());
    let provider =
        AnthropicProvider::from_config("live", &cfg(ProviderKind::Anthropic, model), key).unwrap();
    let out = complete_structured::<Sum>(&provider, request())
        .await
        .unwrap();
    assert_eq!(out.value.total, 5);
    assert!(out.responses[0].usage.output_tokens > 0);
}

#[tokio::test]
async fn openai_structured() {
    let Some(key) = enabled("OPENAI_API_KEY") else {
        return;
    };
    let Ok(model) = std::env::var("ATTESTMR_LIVE_OPENAI_MODEL") else {
        eprintln!("skipping: ATTESTMR_LIVE_OPENAI_MODEL not set");
        return;
    };
    let provider = OpenAiCompatibleProvider::from_config(
        "live",
        &cfg(ProviderKind::OpenaiCompatible, model),
        Some(key),
    )
    .unwrap();
    let out = complete_structured::<Sum>(&provider, request())
        .await
        .unwrap();
    assert_eq!(out.value.total, 5);
}
