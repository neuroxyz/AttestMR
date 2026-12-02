//! Shared HTTP plumbing: sending with retries for transient failures.

use std::time::Duration;

use reqwest::{RequestBuilder, Response, StatusCode};

use crate::error::LlmError;

/// Longest server-requested wait we honour; beyond this we fail and let the
/// pipeline's own resume handle it.
const MAX_RETRY_AFTER: Duration = Duration::from_secs(60);

/// The error and its causes: reqwest's own message ("error sending request")
/// hides why, such as a refused connection or the air-gap guard.
fn with_causes(e: &dyn std::error::Error) -> String {
    let mut msg = e.to_string();
    let mut source = e.source();
    while let Some(s) = source {
        let text = s.to_string();
        if !msg.contains(&text) {
            msg.push_str(": ");
            msg.push_str(&text);
        }
        source = s.source();
    }
    msg
}

pub(crate) fn client(timeout_secs: u64) -> Result<reqwest::Client, LlmError> {
    attestmr_core::privacy::guard_client(reqwest::Client::builder())
        .timeout(Duration::from_secs(timeout_secs))
        .user_agent(concat!("attestmr/", env!("CARGO_PKG_VERSION")))
        .build()
        .map_err(|e| LlmError::Transport {
            provider: "http".into(),
            message: e.to_string(),
        })
}

/// Sends the request built by `build`, retrying transient failures up to
/// `max_retries` times. Returns the first non-retryable response, which may
/// still be an error status for the caller to decode.
pub(crate) async fn send_with_retries(
    provider: &str,
    max_retries: u32,
    base_delay: Duration,
    build: impl Fn() -> RequestBuilder,
) -> Result<Response, LlmError> {
    let mut attempt = 0;
    loop {
        let result = build().send().await;
        let retry_in = match &result {
            Ok(resp) => retry_delay(resp, attempt, base_delay),
            // Connection-level failures are worth another try; the request body was
            // not processed or the server never answered.
            Err(e) if e.is_connect() || e.is_timeout() => Some(backoff(attempt, base_delay)),
            Err(_) => None,
        };
        match (retry_in, attempt < max_retries) {
            (Some(delay), true) => {
                tracing::warn!(
                    provider,
                    attempt,
                    ?delay,
                    "transient provider failure, retrying"
                );
                tokio::time::sleep(delay).await;
                attempt += 1;
            }
            _ => {
                return result.map_err(|e| LlmError::Transport {
                    provider: provider.to_owned(),
                    // Without the URL: it may carry credentials for some self-hosted servers.
                    message: with_causes(&e.without_url()),
                });
            }
        }
    }
}

fn retry_delay(resp: &Response, attempt: u32, base: Duration) -> Option<Duration> {
    let status = resp.status();
    let headers = resp.headers();
    if headers
        .get("x-should-retry")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.eq_ignore_ascii_case("false"))
    {
        return None;
    }
    let retry_after = headers
        .get(reqwest::header::RETRY_AFTER)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.trim().parse::<f64>().ok())
        .filter(|s| s.is_finite() && *s >= 0.0)
        .map(Duration::from_secs_f64);
    match status {
        // A 429 without retry-after is a spend cap or hard quota: retrying won't help.
        StatusCode::TOO_MANY_REQUESTS => retry_after.filter(|d| *d <= MAX_RETRY_AFTER),
        StatusCode::REQUEST_TIMEOUT
        | StatusCode::INTERNAL_SERVER_ERROR
        | StatusCode::BAD_GATEWAY
        | StatusCode::SERVICE_UNAVAILABLE
        | StatusCode::GATEWAY_TIMEOUT => Some(
            retry_after
                .filter(|d| *d <= MAX_RETRY_AFTER)
                .unwrap_or_else(|| backoff(attempt, base)),
        ),
        // 529: Anthropic's "overloaded".
        s if s.as_u16() == 529 => Some(backoff(attempt, base)),
        _ => None,
    }
}

fn backoff(attempt: u32, base: Duration) -> Duration {
    base.saturating_mul(2u32.saturating_pow(attempt))
        .min(MAX_RETRY_AFTER)
}

/// Reads an error body, keeping it short: bodies can echo prompt content.
pub(crate) async fn error_body(resp: Response) -> String {
    let text = resp.text().await.unwrap_or_default();
    text.chars().take(2000).collect()
}
