//! Request and response shapes of the HTTP clients, against a local mock server.
#![allow(clippy::unwrap_used, clippy::expect_used)] // Panicking is how a test fails.

use std::time::Duration;

use attestmr_core::config::{
    AnthropicOptions, MaxTokensField, OpenAiOptions, ProviderConfig, ProviderKind, ResponseFormat,
    SystemRole,
};
use attestmr_core::Role;
use attestmr_llm::anthropic::AnthropicProvider;
use attestmr_llm::openai::OpenAiCompatibleProvider;
use attestmr_llm::{CompletionRequest, LlmError, LlmProvider, StopReason};
use serde_json::{json, Value};
use wiremock::matchers::{header, method, path};
use wiremock::{Mock, MockServer, Request, ResponseTemplate};

fn config(kind: ProviderKind, base_url: &str) -> ProviderConfig {
    ProviderConfig {
        kind,
        preset: None,
        model: "test-model".into(),
        roles: vec![Role::Coder],
        base_url: Some(base_url.to_owned()),
        api_key_env: None,
        max_output_tokens: 1000,
        timeout_secs: 10,
        max_retries: 2,
        native_structured_output: false,
        anthropic: None,
        openai: None,
        claude_code: None,
    }
}

fn request() -> CompletionRequest {
    CompletionRequest::new(Role::Coder)
        .system("be brief")
        .user("hello")
}

fn body(req: &Request) -> Value {
    serde_json::from_slice(&req.body).unwrap()
}

fn anthropic_ok() -> ResponseTemplate {
    ResponseTemplate::new(200).set_body_json(json!({
        "id": "msg_1", "type": "message", "role": "assistant", "model": "test-model-2026",
        "content": [{"type": "text", "text": "Hi"}, {"type": "text", "text": " there"}],
        "stop_reason": "end_turn", "stop_sequence": null,
        "usage": {"input_tokens": 10, "output_tokens": 3, "cache_creation_input_tokens": 5, "cache_read_input_tokens": 7}
    }))
}

#[tokio::test]
async fn anthropic_request_shape_and_response_parsing() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .and(header("authorization", "Bearer secret-key"))
        .and(header("anthropic-version", "2026-10-21"))
        .and(header("anthropic-workspace-id", "wrkspc_1"))
        .respond_with(anthropic_ok())
        .expect(1)
        .mount(&server)
        .await;
    let mut cfg = config(ProviderKind::Anthropic, &server.uri());
    cfg.anthropic = Some(AnthropicOptions {
        api_version: None,
        workspace_id: Some("wrkspc_1".into()),
    });
    let provider = AnthropicProvider::from_config("a", &cfg, "secret-key".into()).unwrap();
    let resp = provider.complete(&request()).await.unwrap();
    assert_eq!(resp.text, "Hi there");
    assert_eq!(resp.model, "test-model-2026");
    assert_eq!(resp.stop, StopReason::EndTurn);
    assert_eq!(
        (
            resp.usage.input_tokens,
            resp.usage.cache_write_tokens,
            resp.usage.cache_read_tokens
        ),
        (10, 5, 7)
    );

    let sent = body(&server.received_requests().await.unwrap()[0]);
    assert_eq!(sent["model"], "test-model");
    assert_eq!(sent["max_tokens"], 1000);
    assert_eq!(sent["system"], "be brief");
    assert_eq!(
        sent["messages"],
        json!([{"role": "user", "content": "hello"}])
    );
    // API version 2026-10-21 rejects sampling parameters.
    for field in ["temperature", "top_p", "top_k", "output_config"] {
        assert!(sent.get(field).is_none(), "{field} must not be sent");
    }
}

#[tokio::test]
async fn anthropic_native_schema_goes_into_output_config() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(anthropic_ok())
        .mount(&server)
        .await;
    let provider = AnthropicProvider::from_config(
        "a",
        &config(ProviderKind::Anthropic, &server.uri()),
        "k".into(),
    )
    .unwrap();
    let mut req = request();
    req.json_schema = Some(json!({"type": "object"}));
    provider.complete(&req).await.unwrap();
    let sent = body(&server.received_requests().await.unwrap()[0]);
    assert_eq!(
        sent["output_config"],
        json!({"format": {"type": "json_schema", "schema": {"type": "object"}}})
    );
}

#[tokio::test]
async fn anthropic_retries_overload_then_succeeds() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(529).set_body_json(json!({
            "type": "error", "error": {"type": "overloaded_error", "message": "Overloaded"}
        })))
        .up_to_n_times(2)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .respond_with(anthropic_ok())
        .mount(&server)
        .await;
    let provider = AnthropicProvider::from_config(
        "a",
        &config(ProviderKind::Anthropic, &server.uri()),
        "k".into(),
    )
    .unwrap()
    .with_retry_base(Duration::from_millis(1));
    assert_eq!(
        provider.complete(&request()).await.unwrap().text,
        "Hi there"
    );
    assert_eq!(server.received_requests().await.unwrap().len(), 3);
}

#[tokio::test]
async fn spend_cap_429_without_retry_after_is_not_retried() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(429).set_body_json(json!({
            "type": "error", "error": {"type": "rate_limit_error", "message": "usage limit reached"}
        })))
        .mount(&server)
        .await;
    let provider = AnthropicProvider::from_config(
        "a",
        &config(ProviderKind::Anthropic, &server.uri()),
        "k".into(),
    )
    .unwrap()
    .with_retry_base(Duration::from_millis(1));
    let err = provider.complete(&request()).await.unwrap_err();
    assert!(
        matches!(&err, LlmError::Http { status: 429, kind, .. } if kind == "rate_limit_error"),
        "{err}"
    );
    assert_eq!(server.received_requests().await.unwrap().len(), 1);
}

#[tokio::test]
async fn should_retry_false_header_is_respected() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(500).insert_header("x-should-retry", "false"))
        .mount(&server)
        .await;
    let provider = AnthropicProvider::from_config(
        "a",
        &config(ProviderKind::Anthropic, &server.uri()),
        "k".into(),
    )
    .unwrap()
    .with_retry_base(Duration::from_millis(1));
    assert!(provider.complete(&request()).await.is_err());
    assert_eq!(server.received_requests().await.unwrap().len(), 1);
}

#[tokio::test]
async fn anthropic_refusal_is_an_error() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "model": "m", "content": [], "stop_reason": "refusal",
            "usage": {"input_tokens": 1, "output_tokens": 0}
        })))
        .mount(&server)
        .await;
    let provider = AnthropicProvider::from_config(
        "a",
        &config(ProviderKind::Anthropic, &server.uri()),
        "k".into(),
    )
    .unwrap();
    assert!(matches!(
        provider.complete(&request()).await,
        Err(LlmError::Refused { .. })
    ));
}

fn openai_ok() -> ResponseTemplate {
    ResponseTemplate::new(200).set_body_json(json!({
        "id": "chatcmpl-1", "object": "chat.completion", "created": 1, "model": "test-model-0301",
        "choices": [{"index": 0, "message": {"role": "assistant", "content": "Hello", "refusal": null}, "finish_reason": "stop"}],
        "usage": {"prompt_tokens": 20, "completion_tokens": 4, "total_tokens": 24,
                  "prompt_tokens_details": {"cached_tokens": 8}}
    }))
}

#[tokio::test]
async fn openai_request_shape_and_cached_token_split() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .and(header("authorization", "Bearer sk-test"))
        .respond_with(openai_ok())
        .expect(1)
        .mount(&server)
        .await;
    let cfg = config(
        ProviderKind::OpenaiCompatible,
        &format!("{}/v1/", server.uri()),
    );
    let provider =
        OpenAiCompatibleProvider::from_config("o", &cfg, Some("sk-test".into())).unwrap();
    let resp = provider.complete(&request()).await.unwrap();
    assert_eq!(resp.text, "Hello");
    assert_eq!(resp.model, "test-model-0301");
    // prompt_tokens includes cached tokens; we report them separately.
    assert_eq!(
        (
            resp.usage.input_tokens,
            resp.usage.cache_read_tokens,
            resp.usage.output_tokens
        ),
        (12, 8, 4)
    );

    let sent = body(&server.received_requests().await.unwrap()[0]);
    assert_eq!(
        sent["messages"],
        json!([{"role": "system", "content": "be brief"}, {"role": "user", "content": "hello"}])
    );
    assert_eq!(sent["max_completion_tokens"], 1000);
    assert!(sent.get("max_tokens").is_none());
    assert!(sent.get("temperature").is_none());
}

#[tokio::test]
async fn openai_compatible_local_server_options() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(openai_ok())
        .mount(&server)
        .await;
    let mut cfg = config(ProviderKind::OpenaiCompatible, &server.uri());
    cfg.openai = Some(OpenAiOptions {
        max_tokens_field: Some(MaxTokensField::MaxTokens),
        response_format: Some(ResponseFormat::JsonSchema),
        system_role: SystemRole::Developer,
        temperature: Some(0.0),
        seed: Some(7),
    });
    let provider = OpenAiCompatibleProvider::from_config("local", &cfg, None).unwrap();
    let mut req = request();
    req.json_schema = Some(json!({"type": "object"}));
    provider.complete(&req).await.unwrap();
    let received = &server.received_requests().await.unwrap()[0];
    assert!(
        received.headers.get("authorization").is_none(),
        "no key, no header"
    );
    let sent = body(received);
    assert_eq!(sent["max_tokens"], 1000);
    assert_eq!(sent["messages"][0]["role"], "developer");
    assert_eq!(sent["temperature"], 0.0);
    assert_eq!(sent["seed"], 7);
    assert_eq!(sent["response_format"]["type"], "json_schema");
    assert_eq!(
        sent["response_format"]["json_schema"]["schema"],
        json!({"type": "object"})
    );
}

#[tokio::test]
async fn openai_error_body_and_refusal() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(400).set_body_json(json!({
            "error": {"message": "bad model", "type": "invalid_request_error", "code": "model_not_found"}
        })))
        .up_to_n_times(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "choices": [{"message": {"content": null, "refusal": "I can't help"}, "finish_reason": "stop"}]
        })))
        .mount(&server)
        .await;
    let provider = OpenAiCompatibleProvider::from_config(
        "o",
        &config(ProviderKind::OpenaiCompatible, &server.uri()),
        None,
    )
    .unwrap();
    let err = provider.complete(&request()).await.unwrap_err();
    assert!(
        matches!(&err, LlmError::Http { status: 400, kind, message, .. } if kind == "invalid_request_error" && message == "bad model"),
        "{err}"
    );
    assert!(matches!(
        provider.complete(&request()).await,
        Err(LlmError::Refused { .. })
    ));
}

#[tokio::test]
async fn presets_follow_each_service_s_documented_json_mode() {
    use attestmr_core::config::ProviderPreset;
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(openai_ok())
        .mount(&server)
        .await;
    let sent_for = |preset: ProviderPreset| {
        let uri = server.uri();
        let server = &server;
        async move {
            let mut cfg = config(ProviderKind::OpenaiCompatible, &uri);
            cfg.preset = Some(preset);
            let provider =
                OpenAiCompatibleProvider::from_config("p", &cfg, Some("k".into())).unwrap();
            let mut req = request();
            if provider.native_structured_output() {
                req.json_schema = Some(json!({"type": "object"}));
            }
            provider.complete(&req).await.unwrap();
            body(server.received_requests().await.unwrap().last().unwrap())
        }
    };
    let deepseek = sent_for(ProviderPreset::Deepseek).await;
    assert_eq!(deepseek["response_format"], json!({"type": "json_object"}));
    assert_eq!(deepseek["max_tokens"], 1000);
    let gemini = sent_for(ProviderPreset::Gemini).await;
    assert!(
        gemini.get("response_format").is_none(),
        "schema in the prompt only"
    );
    let kimi = sent_for(ProviderPreset::Kimi).await;
    assert_eq!(kimi["response_format"]["type"], "json_schema");
    assert_eq!(kimi["max_completion_tokens"], 1000);
}

#[test]
fn preset_defaults_and_overrides() {
    use attestmr_core::config::{Config, ProviderPreset};
    let mut cfg = config(ProviderKind::OpenaiCompatible, "x");
    cfg.base_url = None;
    cfg.preset = Some(ProviderPreset::Deepseek);
    assert_eq!(
        cfg.effective_base_url().as_deref(),
        Some("https://api.deepseek.com")
    );
    assert_eq!(
        cfg.effective_api_key_env().as_deref(),
        Some("DEEPSEEK_API_KEY")
    );
    cfg.preset = Some(ProviderPreset::Ollama);
    assert_eq!(
        cfg.effective_api_key_env(),
        None,
        "local servers need no key"
    );
    cfg.base_url = Some("http://gpu-box:11434/v1".into());
    assert_eq!(
        cfg.effective_base_url().as_deref(),
        Some("http://gpu-box:11434/v1"),
        "explicit settings win"
    );
    cfg.openai = Some(OpenAiOptions {
        response_format: Some(ResponseFormat::JsonSchema),
        ..OpenAiOptions::default()
    });
    assert_eq!(cfg.effective_response_format(), ResponseFormat::JsonSchema);

    let bad = "[providers.a]\nkind = \"anthropic\"\npreset = \"gemini\"\nmodel = \"m\"\n";
    assert!(
        Config::from_toml(bad).is_err(),
        "presets only apply to OpenAI-compatible providers"
    );
    let good = "[providers.k]\nkind = \"openai_compatible\"\npreset = \"kimi\"\nmodel = \"kimi-k3\"\nroles = [\"reviewer_b\"]\n";
    assert!(Config::from_toml(good).is_ok());
}
