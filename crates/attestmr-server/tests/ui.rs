//! The team page is served with a strict policy and never builds HTML from data.
#![allow(clippy::unwrap_used, clippy::expect_used)] // Panicking is how a test fails.

use std::sync::Arc;

use async_trait::async_trait;
use attestmr_core::{NewRun, Redactor, Store};
use attestmr_server::{router, CommandSink, ForgeEvent, Metrics, ServerState};
use axum::body::Body;
use axum::http::{Request, StatusCode};
use tower::ServiceExt;

struct Nothing;
#[async_trait]
impl CommandSink for Nothing {
    async fn handle(&self, _: ForgeEvent) -> Result<(), String> {
        Ok(())
    }
}

async fn get(
    app: &axum::Router,
    path: &str,
    token: Option<&str>,
) -> (StatusCode, axum::http::HeaderMap, String) {
    let mut req = Request::get(path);
    if let Some(t) = token {
        req = req.header("authorization", format!("Bearer {t}"));
    }
    let resp = app
        .clone()
        .oneshot(req.body(Body::empty()).unwrap())
        .await
        .unwrap();
    let (parts, body) = resp.into_parts();
    let text =
        String::from_utf8(axum::body::to_bytes(body, 1 << 22).await.unwrap().to_vec()).unwrap();
    (parts.status, parts.headers, text)
}

#[tokio::test]
async fn page_assets_and_cost_in_run_status() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open_in(dir.path(), Redactor::new()).await.unwrap();
    let run = store
        .create_run(NewRun::new("/repo", "main"))
        .await
        .unwrap();
    let app = router(Arc::new(ServerState {
        store,
        data_dir: dir.path().to_path_buf(),
        github_secret: None,
        gitlab_secret: None,
        bot_username: None,
        api_token: Some("t0k".into()),
        sink: Arc::new(Nothing),
        reports: None,
        metrics: Metrics::default(),
    }));

    let (status, headers, html) = get(&app, "/", None).await;
    assert_eq!(status, StatusCode::OK);
    assert!(headers["content-type"]
        .to_str()
        .unwrap()
        .starts_with("text/html"));
    let csp = headers["content-security-policy"].to_str().unwrap();
    assert!(
        csp.contains("default-src 'none'")
            && csp.contains("script-src 'self'")
            && csp.contains("frame-ancestors 'none'"),
        "{csp}"
    );
    assert_eq!(headers["x-content-type-options"], "nosniff");
    assert!(
        html.contains("/ui/app.js") && !html.contains("<script>"),
        "no inline script"
    );

    let (status, headers, js) = get(&app, "/ui/app.js", None).await;
    assert_eq!(status, StatusCode::OK);
    assert!(headers["content-type"]
        .to_str()
        .unwrap()
        .starts_with("text/javascript"));
    // Data reaches the page as text only.
    for sink in [
        "innerHTML",
        "outerHTML",
        "insertAdjacentHTML",
        "document.write",
        "eval(",
        "new Function",
    ] {
        assert!(!js.contains(sink), "app.js uses {sink}");
    }
    assert!(
        js.contains("sessionStorage") && !js.contains("localStorage"),
        "the token stays in the tab"
    );
    let (status, _, _) = get(&app, "/ui/app.css", None).await;
    assert_eq!(status, StatusCode::OK);

    // The page needs no token to load, but its data does.
    let (status, _, _) = get(&app, &format!("/api/runs/{}", run.id), None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let (status, _, body) = get(&app, &format!("/api/runs/{}", run.id), Some("t0k")).await;
    assert_eq!(status, StatusCode::OK);
    let v: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(v["cost"]["total"], serde_json::json!(0.0));
}
