//! Calls real provider APIs. Run with:
//! `ATTESTMR_LIVE=1 ANTHROPIC_API_KEY=... cargo test -p attestmr-llm --features live --test live`
//! Optional: ATTESTMR_LIVE_ANTHROPIC_MODEL, OPENAI_API_KEY with ATTESTMR_LIVE_OPENAI_MODEL,
//! CLAUDE_CODE_OAUTH_TOKEN for the claude_code provider (in the sandbox, with the
//! agent image from docker/agents/claude.Dockerfile; ATTESTMR_CLAUDE_IMAGE and
//! ATTESTMR_PROXY_IMAGE pick other tags).
#![cfg(feature = "live")]
#![allow(clippy::unwrap_used, clippy::expect_used)] // Panicking is how a test fails.

use attestmr_core::config::{
    AgentAuth, ClaudeCodeOptions, ProviderConfig, ProviderKind, SandboxConfig,
};
use attestmr_core::Redactor;
use attestmr_core::Role;
use attestmr_llm::anthropic::AnthropicProvider;
use attestmr_llm::claude_code::ClaudeCodeProvider;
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
        preset: None,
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
        claude_code: None,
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

#[tokio::test]
async fn claude_code_structured_in_the_sandbox() {
    let Some(token) = enabled("CLAUDE_CODE_OAUTH_TOKEN") else {
        return;
    };
    let mut pc = cfg(ProviderKind::ClaudeCode, "sonnet".into());
    pc.timeout_secs = 300;
    pc.claude_code = Some(ClaudeCodeOptions {
        auth: AgentAuth::Subscription,
        image: Some(
            std::env::var("ATTESTMR_CLAUDE_IMAGE")
                .unwrap_or_else(|_| "attestmr-agent-claude:dev".into()),
        ),
    });
    let sandbox = SandboxConfig {
        egress_proxy_image: Some(
            std::env::var("ATTESTMR_PROXY_IMAGE").unwrap_or_else(|_| "attestmr:dev".into()),
        ),
        ..SandboxConfig::default()
    };
    let redactor = Redactor::new();
    redactor.register(token.clone());
    let provider = ClaudeCodeProvider::from_config("live", &pc, token, &sandbox, &redactor);
    let out = complete_structured::<Sum>(&provider, request())
        .await
        .unwrap();
    assert_eq!(out.value.total, 5);
    assert!(out.responses[0].usage.output_tokens > 0);
}
