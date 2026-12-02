//! The embeddings client against a mock server.
#![allow(clippy::unwrap_used, clippy::expect_used)] // Panicking is how a test fails.

use attestmr_core::config::Config;
use attestmr_core::Redactor;
use attestmr_llm::embed::from_config_with_env;
use serde_json::{json, Value};
use wiremock::matchers::{header, method, path};
use wiremock::{Mock, MockServer, Request, Respond, ResponseTemplate};

/// Answers with one vector per input, in reverse order, each tagged with its index.
struct Reversed;
impl Respond for Reversed {
    fn respond(&self, r: &Request) -> ResponseTemplate {
        let body: Value = serde_json::from_slice(&r.body).unwrap();
        let n = body["input"].as_array().unwrap().len();
        let data: Vec<Value> = (0..n)
            .rev()
            .map(|i| json!({"index": i, "embedding": [i as f32, 1.0]}))
            .collect();
        ResponseTemplate::new(200).set_body_json(json!({"data": data}))
    }
}

fn config(uri: &str, batch: usize) -> Config {
    Config::from_toml(&format!(
        r#"
        [providers.emb]
        kind = "openai_compatible"
        model = "unused"
        base_url = "{uri}/v1"
        api_key_env = "EMB_KEY"
        [memory.embeddings]
        provider = "emb"
        model = "embed-small"
        batch = {batch}
        "#
    ))
    .unwrap()
}

#[tokio::test]
async fn batches_keep_order_and_secrets_stay_home() {
    let s = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/embeddings"))
        .and(header("authorization", "Bearer k-123"))
        .respond_with(Reversed)
        .mount(&s)
        .await;
    let redactor = Redactor::new();
    redactor.register("hunter2-secret");
    let e = from_config_with_env(&config(&s.uri(), 2), &redactor, |_| Some("k-123".into()))
        .unwrap()
        .unwrap();
    assert_eq!(e.model(), "embed-small");
    let texts: Vec<String> = ["a", "b", "token hunter2-secret leaked"]
        .map(String::from)
        .to_vec();
    let v = e.embed(&texts).await.unwrap();
    assert_eq!(
        v,
        vec![vec![0.0, 1.0], vec![1.0, 1.0], vec![0.0, 1.0]],
        "index order within each batch"
    );
    let reqs = s.received_requests().await.unwrap();
    assert_eq!(reqs.len(), 2, "two batches of at most two");
    let sent = String::from_utf8_lossy(&reqs[1].body).into_owned();
    assert!(!sent.contains("hunter2-secret"), "{sent}");
    let first: Value = serde_json::from_slice(&reqs[0].body).unwrap();
    assert_eq!(first["model"], "embed-small");
}

#[tokio::test]
async fn a_short_answer_is_an_error_and_no_config_means_no_embedder() {
    let s = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/embeddings"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({"data": [{"index": 0, "embedding": [1.0]}]})),
        )
        .mount(&s)
        .await;
    let e = from_config_with_env(&config(&s.uri(), 8), &Redactor::new(), |_| Some("k".into()))
        .unwrap()
        .unwrap();
    assert!(e.embed(&["a".into(), "b".into()]).await.is_err());
    assert!(
        from_config_with_env(&Config::default(), &Redactor::new(), |_| None)
            .unwrap()
            .is_none()
    );
    assert!(
        from_config_with_env(&config(&s.uri(), 8), &Redactor::new(), |_| None).is_err(),
        "a configured key must be set"
    );
}
