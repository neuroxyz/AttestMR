//! Webhook and API server.
//!
//! Webhooks from GitHub and GitLab are authenticated, deduplicated by
//! delivery id, reduced to a few events and handed to a [`CommandSink`],
//! which the `attestmr serve` binary implements with the same code paths as
//! the CLI. The server itself never touches a merge request, so it cannot
//! merge one. A small read-only JSON API serves the editor extension and
//! the team page at `/`.

pub mod events;
pub mod verify;

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use async_trait::async_trait;
use attestmr_core::{RunId, Store};
use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{json, Value};
use subtle::ConstantTimeEq;

pub use events::ForgeEvent;

/// Acts on webhook events. Implementations should return quickly and run
/// long work (pipeline steps) in the background.
#[async_trait]
pub trait CommandSink: Send + Sync {
    async fn handle(&self, event: ForgeEvent) -> Result<(), String>;
}

/// Renders a run's report for the API; supplied by the binary.
#[async_trait]
pub trait ReportSource: Send + Sync {
    async fn report(&self, run: RunId) -> Result<Value, String>;
}

#[derive(Default)]
pub struct Metrics {
    received: AtomicU64,
    rejected: AtomicU64,
    duplicates: AtomicU64,
    ignored: AtomicU64,
    handled: AtomicU64,
    failed: AtomicU64,
}

impl Metrics {
    fn render(&self) -> String {
        let mut out = String::new();
        for (name, help, v) in [
            ("received", "Webhook deliveries received", &self.received),
            (
                "rejected",
                "Deliveries with a bad signature or token",
                &self.rejected,
            ),
            (
                "duplicates",
                "Retried deliveries already handled",
                &self.duplicates,
            ),
            (
                "ignored",
                "Deliveries with nothing to act on",
                &self.ignored,
            ),
            (
                "handled",
                "Events passed to the command handler",
                &self.handled,
            ),
            (
                "failed",
                "Events the command handler failed on",
                &self.failed,
            ),
        ] {
            out.push_str(&format!(
                "# HELP attestmr_webhooks_{name}_total {help}\n# TYPE attestmr_webhooks_{name}_total counter\nattestmr_webhooks_{name}_total {}\n",
                v.load(Ordering::Relaxed)
            ));
        }
        out
    }
}

pub struct ServerState {
    pub store: Store,
    pub data_dir: PathBuf,
    /// GitHub HMAC key; GitHub webhooks are refused when unset.
    pub github_secret: Option<Vec<u8>>,
    /// GitLab secret token; GitLab webhooks are refused when unset.
    pub gitlab_secret: Option<Vec<u8>>,
    /// AttestMR's own account; its comments are never commands.
    pub bot_username: Option<String>,
    /// Bearer token for the JSON API; the API is off when unset.
    pub api_token: Option<String>,
    pub sink: Arc<dyn CommandSink>,
    pub reports: Option<Arc<dyn ReportSource>>,
    pub metrics: Metrics,
}

/// Forges send at most a few MB; anything larger is not a webhook we handle.
const MAX_BODY: usize = 5 * 1024 * 1024;

pub fn router(state: Arc<ServerState>) -> Router {
    Router::new()
        .route("/", get(ui_index))
        .route("/ui/app.js", get(ui_script))
        .route("/ui/app.css", get(ui_style))
        .route("/healthz", get(|| async { "ok" }))
        .route("/metrics", get(metrics))
        .route("/webhooks/github", post(github))
        .route("/webhooks/gitlab", post(gitlab))
        .route("/api/runs", get(list_runs))
        .route("/api/runs/{id}", get(run_status))
        .route("/api/runs/{id}/events", get(run_events))
        .route("/api/runs/{id}/report", get(run_report))
        .route("/api/runs/{id}/spec", get(run_spec))
        .layer(DefaultBodyLimit::max(MAX_BODY))
        .with_state(state)
}

// The team page. It is static; all data comes from the token-protected API.
const UI_HTML: &str = include_str!("../ui/index.html");
const UI_JS: &str = include_str!("../ui/app.js");
const UI_CSS: &str = include_str!("../ui/app.css");

/// Only this origin's own script, style and API; never framed.
const UI_CSP: &str = "default-src 'none'; script-src 'self'; style-src 'self'; connect-src 'self'; img-src 'self'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'";

fn ui_file(content_type: &'static str, body: &'static str) -> Response {
    (
        [
            ("content-type", content_type),
            ("content-security-policy", UI_CSP),
            ("x-content-type-options", "nosniff"),
            ("referrer-policy", "no-referrer"),
            ("cache-control", "no-cache"),
        ],
        body,
    )
        .into_response()
}

async fn ui_index() -> Response {
    ui_file("text/html; charset=utf-8", UI_HTML)
}

async fn ui_script() -> Response {
    ui_file("text/javascript; charset=utf-8", UI_JS)
}

async fn ui_style() -> Response {
    ui_file("text/css; charset=utf-8", UI_CSS)
}

async fn metrics(State(s): State<Arc<ServerState>>) -> impl IntoResponse {
    (
        [("content-type", "text/plain; version=0.0.4")],
        s.metrics.render(),
    )
}

fn header<'a>(h: &'a HeaderMap, name: &str) -> Option<&'a str> {
    h.get(name).and_then(|v| v.to_str().ok())
}

fn reply(status: StatusCode, msg: &str) -> Response {
    (status, Json(json!({ "status": msg }))).into_response()
}

/// Dedupe, filter and dispatch an authenticated delivery.
async fn dispatch(s: &ServerState, delivery: Option<&str>, event: Option<ForgeEvent>) -> Response {
    let Some(event) = event else {
        s.metrics.ignored.fetch_add(1, Ordering::Relaxed);
        return reply(StatusCode::OK, "ignored");
    };
    if let (ForgeEvent::Comment { author, .. }, Some(bot)) = (&event, &s.bot_username) {
        if author.eq_ignore_ascii_case(bot) {
            s.metrics.ignored.fetch_add(1, Ordering::Relaxed);
            return reply(StatusCode::OK, "ignored");
        }
    }
    let Some(id) = delivery.filter(|d| !d.is_empty() && d.len() <= 200) else {
        return reply(StatusCode::BAD_REQUEST, "missing delivery id");
    };
    match s.store.claim_delivery(id).await {
        Ok(true) => {}
        Ok(false) => {
            s.metrics.duplicates.fetch_add(1, Ordering::Relaxed);
            return reply(StatusCode::OK, "duplicate");
        }
        Err(e) => {
            tracing::error!(error = %e, "recording webhook delivery");
            return reply(StatusCode::INTERNAL_SERVER_ERROR, "storage error");
        }
    }
    match s.sink.handle(event).await {
        Ok(()) => {
            s.metrics.handled.fetch_add(1, Ordering::Relaxed);
            reply(StatusCode::ACCEPTED, "accepted")
        }
        Err(e) => {
            s.metrics.failed.fetch_add(1, Ordering::Relaxed);
            tracing::warn!(error = %e, "webhook event failed");
            // Let the forge's retry try again.
            let _ = s.store.release_delivery(id).await;
            reply(StatusCode::INTERNAL_SERVER_ERROR, "handler failed")
        }
    }
}

async fn github(State(s): State<Arc<ServerState>>, headers: HeaderMap, body: Bytes) -> Response {
    s.metrics.received.fetch_add(1, Ordering::Relaxed);
    let ok = s.github_secret.as_deref().is_some_and(|k| {
        verify::github_signature(k, &body, header(&headers, "x-hub-signature-256"))
    });
    if !ok {
        s.metrics.rejected.fetch_add(1, Ordering::Relaxed);
        return reply(StatusCode::UNAUTHORIZED, "bad signature");
    }
    let Ok(payload) = serde_json::from_slice::<Value>(&body) else {
        return reply(StatusCode::BAD_REQUEST, "invalid JSON");
    };
    let event = events::github(header(&headers, "x-github-event").unwrap_or(""), &payload);
    let delivery = header(&headers, "x-github-delivery").map(|d| format!("github:{d}"));
    dispatch(&s, delivery.as_deref(), event).await
}

async fn gitlab(State(s): State<Arc<ServerState>>, headers: HeaderMap, body: Bytes) -> Response {
    s.metrics.received.fetch_add(1, Ordering::Relaxed);
    let ok = s
        .gitlab_secret
        .as_deref()
        .is_some_and(|k| verify::gitlab_token(k, header(&headers, "x-gitlab-token")));
    if !ok {
        s.metrics.rejected.fetch_add(1, Ordering::Relaxed);
        return reply(StatusCode::UNAUTHORIZED, "bad token");
    }
    let Ok(payload) = serde_json::from_slice::<Value>(&body) else {
        return reply(StatusCode::BAD_REQUEST, "invalid JSON");
    };
    let event = events::gitlab(header(&headers, "x-gitlab-event").unwrap_or(""), &payload);
    // `webhook-id` (and its legacy twin `Idempotency-Key`) stays the same across retries.
    let delivery = ["webhook-id", "idempotency-key", "x-gitlab-event-uuid"]
        .iter()
        .find_map(|h| header(&headers, h))
        .map(|d| format!("gitlab:{d}"));
    dispatch(&s, delivery.as_deref(), event).await
}

/// A small error so the API helpers can use `?`; becomes a JSON reply.
struct ApiError(StatusCode, String);

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        reply(self.0, &self.1)
    }
}

fn authorized(s: &ServerState, headers: &HeaderMap) -> Result<(), ApiError> {
    let Some(token) = &s.api_token else {
        return Err(ApiError(
            StatusCode::NOT_FOUND,
            "API disabled; set an API token".into(),
        ));
    };
    let given = header(headers, "authorization")
        .and_then(|h| h.strip_prefix("Bearer "))
        .unwrap_or("");
    if given.len() == token.len() && bool::from(given.as_bytes().ct_eq(token.as_bytes())) {
        Ok(())
    } else {
        Err(ApiError(StatusCode::UNAUTHORIZED, "bad API token".into()))
    }
}

fn parse_run(id: &str) -> Result<RunId, ApiError> {
    id.parse()
        .map_err(|_| ApiError(StatusCode::BAD_REQUEST, "invalid run id".into()))
}

#[derive(Deserialize)]
struct ListQuery {
    limit: Option<u32>,
}

async fn list_runs(
    State(s): State<Arc<ServerState>>,
    headers: HeaderMap,
    Query(q): Query<ListQuery>,
) -> Response {
    if let Err(e) = authorized(&s, &headers) {
        return e.into_response();
    }
    match s.store.list_runs(q.limit.unwrap_or(20).min(200)).await {
        Ok(runs) => Json(json!(runs
            .into_iter()
            .map(|(id, status, created)| json!({ "id": id.to_string(), "status": status, "created_at": created }))
            .collect::<Vec<_>>()))
        .into_response(),
        Err(e) => reply(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string()),
    }
}

async fn run_status(
    State(s): State<Arc<ServerState>>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Response {
    if let Err(e) = authorized(&s, &headers).and_then(|()| parse_run(&id).map(|_| ())) {
        return e.into_response();
    }
    let Ok(id) = parse_run(&id) else {
        return reply(StatusCode::BAD_REQUEST, "invalid run id");
    };
    match s.store.load_run(id).await {
        Ok(run) => {
            let mut v = json!(run);
            if let Ok(cost) = s.store.cost(id).await {
                v["cost"] = json!(cost);
            }
            Json(v).into_response()
        }
        Err(_) => reply(StatusCode::NOT_FOUND, "no such run"),
    }
}

async fn run_events(
    State(s): State<Arc<ServerState>>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Response {
    if let Err(e) = authorized(&s, &headers).and_then(|()| parse_run(&id).map(|_| ())) {
        return e.into_response();
    }
    let Ok(id) = parse_run(&id) else {
        return reply(StatusCode::BAD_REQUEST, "invalid run id");
    };
    // Event payloads were redacted when they were written.
    match s.store.events(id).await {
        Ok(ev) => Json(json!(ev)).into_response(),
        Err(_) => reply(StatusCode::NOT_FOUND, "no such run"),
    }
}

async fn run_report(
    State(s): State<Arc<ServerState>>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Response {
    if let Err(e) = authorized(&s, &headers).and_then(|()| parse_run(&id).map(|_| ())) {
        return e.into_response();
    }
    let Ok(id) = parse_run(&id) else {
        return reply(StatusCode::BAD_REQUEST, "invalid run id");
    };
    let Some(reports) = &s.reports else {
        return reply(StatusCode::NOT_FOUND, "reports unavailable");
    };
    match reports.report(id).await {
        Ok(v) => Json(v).into_response(),
        Err(e) => reply(StatusCode::NOT_FOUND, &e),
    }
}

async fn run_spec(
    State(s): State<Arc<ServerState>>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Response {
    if let Err(e) = authorized(&s, &headers) {
        return e.into_response();
    }
    let Ok(id) = parse_run(&id) else {
        return reply(StatusCode::BAD_REQUEST, "invalid run id");
    };
    let dir = attestmr_spec::SpecDir::new(&s.data_dir, &id.to_string());
    let (Ok(json), Ok(markdown)) = (
        std::fs::read_to_string(dir.json_path()),
        std::fs::read_to_string(dir.markdown_path()),
    ) else {
        return reply(StatusCode::NOT_FOUND, "no spec for this run");
    };
    match serde_json::from_str::<Value>(&json) {
        Ok(spec) => Json(json!({ "spec": spec, "markdown": markdown })).into_response(),
        Err(_) => reply(
            StatusCode::INTERNAL_SERVER_ERROR,
            "stored spec is unreadable",
        ),
    }
}
