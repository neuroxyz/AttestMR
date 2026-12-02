//! In air-gapped mode a provider on the private network works and one on a
//! public host is refused before any connection. Its own test binary,
//! because the guard is process-wide.
#![allow(clippy::unwrap_used, clippy::expect_used)] // Panicking is how a test fails.

use attestmr_core::config::{Config, Role};
use attestmr_llm::{CompletionRequest, LlmProvider};
use wiremock::matchers::method;
use wiremock::{Mock, MockServer, ResponseTemplate};

fn provider(base_url: &str) -> attestmr_llm::openai::OpenAiCompatibleProvider {
    let config = Config::from_toml(&format!(
        "[providers.p]\nkind = \"openai_compatible\"\nmodel = \"m\"\nbase_url = \"{base_url}\"\nroles = [\"coder\"]\nmax_retries = 0\n"
    ))
    .unwrap();
    attestmr_llm::openai::OpenAiCompatibleProvider::from_config("p", &config.providers["p"], None)
        .unwrap()
}

#[tokio::test]
async fn private_hosts_work_and_public_ones_are_refused() {
    let gapped = Config::from_toml(
        "[privacy]\nair_gapped = true\n[sandbox]\nregistries = [\"nexus.internal\"]\n",
    )
    .unwrap();
    attestmr_core::privacy::install(&gapped);
    assert!(attestmr_core::privacy::air_gapped());

    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "choices": [{"message": {"content": "hi"}, "finish_reason": "stop"}],
            "usage": {"prompt_tokens": 1, "completion_tokens": 1}
        })))
        .mount(&server)
        .await;
    let local = provider(&format!("{}/v1", server.uri()));
    let ok = local
        .complete(&CompletionRequest::new(Role::Coder).user("hello"))
        .await;
    assert!(ok.is_ok(), "{ok:?}");

    let public = provider("https://api.openai.com/v1");
    let err = public
        .complete(&CompletionRequest::new(Role::Coder).user("hello"))
        .await
        .unwrap_err()
        .to_string();
    assert!(err.contains("air-gapped"), "{err}");
}
