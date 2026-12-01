//! Webhook authentication, deduplication and event parsing for both forges.
#![allow(clippy::unwrap_used, clippy::expect_used)] // Panicking is how a test fails.

use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use attestmr_core::{Redactor, Store};
use attestmr_server::{router, CommandSink, ForgeEvent, Metrics, ServerState};
use axum::body::Body;
use axum::http::{Request, StatusCode};
use hmac::{Hmac, KeyInit, Mac};
use serde_json::{json, Value};
use sha2::Sha256;
use tower::ServiceExt;

#[derive(Default)]
struct Recorder {
    events: Mutex<Vec<ForgeEvent>>,
    fail_next: Mutex<bool>,
}

#[async_trait]
impl CommandSink for Recorder {
    async fn handle(&self, event: ForgeEvent) -> Result<(), String> {
        if std::mem::take(&mut *self.fail_next.lock().unwrap()) {
            return Err("transient".into());
        }
        self.events.lock().unwrap().push(event);
        Ok(())
    }
}

async fn server() -> (axum::Router, Arc<Recorder>, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open_in(dir.path(), Redactor::new()).await.unwrap();
    let sink = Arc::new(Recorder::default());
    let state = ServerState {
        store,
        data_dir: dir.path().to_path_buf(),
        github_secret: Some(b"gh-secret".to_vec()),
        gitlab_secret: Some(b"gl-secret".to_vec()),
        bot_username: Some("attestmr-bot".into()),
        api_token: Some("api-token".into()),
        sink: sink.clone(),
        reports: None,
        metrics: Metrics::default(),
    };
    (router(Arc::new(state)), sink, dir)
}

fn sign(body: &[u8]) -> String {
    let mut mac = Hmac::<Sha256>::new_from_slice(b"gh-secret").unwrap();
    mac.update(body);
    format!("sha256={}", hex::encode(mac.finalize().into_bytes()))
}

async fn send(app: &axum::Router, req: Request<Body>) -> (StatusCode, Value) {
    let resp = app.clone().oneshot(req).await.unwrap();
    let status = resp.status();
    let bytes = axum::body::to_bytes(resp.into_body(), 1 << 20)
        .await
        .unwrap();
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}

fn gh(event: &str, delivery: &str, payload: &Value, signature: Option<String>) -> Request<Body> {
    let body = serde_json::to_vec(payload).unwrap();
    let sig = signature.unwrap_or_else(|| sign(&body));
    Request::post("/webhooks/github")
        .header("x-github-event", event)
        .header("x-github-delivery", delivery)
        .header("x-hub-signature-256", sig)
        .body(Body::from(body))
        .unwrap()
}

fn gh_comment(author: &str, body: &str) -> Value {
    json!({"action": "created", "repository": {"full_name": "acme/shop"}, "issue": {"number": 7, "pull_request": {"url": "x"}},
           "comment": {"id": 1, "body": body, "user": {"login": author}}})
}

#[tokio::test]
async fn github_comment_is_verified_deduplicated_and_dispatched() {
    let (app, sink, _d) = server().await;
    let payload = gh_comment("alice", "LGTM\n/attestmr approve");
    let (status, _) = send(
        &app,
        gh("issue_comment", "d-1", &payload, Some("sha256=00".into())),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert!(sink.events.lock().unwrap().is_empty());

    let (status, v) = send(&app, gh("issue_comment", "d-1", &payload, None)).await;
    assert_eq!(
        (status, v["status"].as_str()),
        (StatusCode::ACCEPTED, Some("accepted"))
    );
    let (status, v) = send(&app, gh("issue_comment", "d-1", &payload, None)).await;
    assert_eq!(
        (status, v["status"].as_str()),
        (StatusCode::OK, Some("duplicate"))
    );
    assert_eq!(
        *sink.events.lock().unwrap(),
        vec![ForgeEvent::Comment {
            forge: "github".into(),
            project: "acme/shop".into(),
            mr: 7,
            author: "alice".into(),
            body: "LGTM\n/attestmr approve".into()
        }]
    );
}

#[tokio::test]
async fn bot_and_command_free_comments_are_ignored() {
    let (app, sink, _d) = server().await;
    let (_, v) = send(
        &app,
        gh(
            "issue_comment",
            "d-2",
            &gh_comment("attestmr-bot", "/attestmr approve"),
            None,
        ),
    )
    .await;
    assert_eq!(v["status"], "ignored");
    let (_, v) = send(
        &app,
        gh(
            "issue_comment",
            "d-3",
            &gh_comment("alice", "please run /attestmr approve later"),
            None,
        ),
    )
    .await;
    assert_eq!(
        v["status"], "ignored",
        "commands only count at the start of a line"
    );
    let mut issue = gh_comment("alice", "/attestmr approve");
    issue["issue"]
        .as_object_mut()
        .unwrap()
        .remove("pull_request");
    let (_, v) = send(&app, gh("issue_comment", "d-4", &issue, None)).await;
    assert_eq!(
        v["status"], "ignored",
        "plain issues are not merge requests"
    );
    assert!(sink.events.lock().unwrap().is_empty());
}

#[tokio::test]
async fn failed_handling_lets_the_retry_through() {
    let (app, sink, _d) = server().await;
    *sink.fail_next.lock().unwrap() = true;
    let payload = gh_comment("alice", "/attestmr run");
    let (status, _) = send(&app, gh("issue_comment", "d-5", &payload, None)).await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    let (status, _) = send(&app, gh("issue_comment", "d-5", &payload, None)).await;
    assert_eq!(status, StatusCode::ACCEPTED);
    assert_eq!(sink.events.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn github_label_and_close_events() {
    let (app, sink, _d) = server().await;
    let pr =
        json!({"head": {"ref": "feature", "sha": "abc"}, "base": {"ref": "main"}, "merged": true});
    let labeled = json!({"action": "labeled", "number": 9, "label": {"name": "attestmr"}, "pull_request": pr, "repository": {"full_name": "acme/shop"}});
    let closed = json!({"action": "closed", "number": 9, "pull_request": pr, "repository": {"full_name": "acme/shop"}});
    send(&app, gh("pull_request", "d-6", &labeled, None)).await;
    send(&app, gh("pull_request", "d-7", &closed, None)).await;
    let ev = sink.events.lock().unwrap().clone();
    assert_eq!(
        ev[0],
        ForgeEvent::Labeled {
            forge: "github".into(),
            project: "acme/shop".into(),
            mr: 9,
            head_ref: "feature".into(),
            base_ref: "main".into()
        }
    );
    assert_eq!(
        ev[1],
        ForgeEvent::Closed {
            forge: "github".into(),
            project: "acme/shop".into(),
            mr: 9,
            merged: true
        }
    );
}

fn gl(event: &str, uuid: &str, token: &str, payload: &Value) -> Request<Body> {
    Request::post("/webhooks/gitlab")
        .header("x-gitlab-event", event)
        .header("x-gitlab-token", token)
        .header("webhook-id", uuid)
        .body(Body::from(serde_json::to_vec(payload).unwrap()))
        .unwrap()
}

#[tokio::test]
async fn gitlab_note_and_label_events() {
    let (app, sink, _d) = server().await;
    let note = json!({"object_kind": "note", "user": {"username": "bob"}, "project": {"path_with_namespace": "acme/shop"},
        "object_attributes": {"note": "/attestmr dismiss SEC-1a2b test fixture", "noteable_type": "MergeRequest"}, "merge_request": {"iid": 3}});
    let (status, _) = send(&app, gl("Note Hook", "u-1", "wrong", &note)).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let (status, _) = send(&app, gl("Note Hook", "u-1", "gl-secret", &note)).await;
    assert_eq!(status, StatusCode::ACCEPTED);
    let (_, v) = send(&app, gl("Note Hook", "u-1", "gl-secret", &note)).await;
    assert_eq!(v["status"], "duplicate");

    let label = |prev: Value| {
        json!({"object_kind": "merge_request", "project": {"path_with_namespace": "acme/shop"},
        "object_attributes": {"iid": 3, "action": "update", "source_branch": "feat", "target_branch": "main"},
        "labels": [{"title": "attestmr"}], "changes": {"labels": {"previous": prev, "current": [{"title": "attestmr"}]}}})
    };
    send(
        &app,
        gl("Merge Request Hook", "u-2", "gl-secret", &label(json!([]))),
    )
    .await;
    let (_, v) = send(
        &app,
        gl(
            "Merge Request Hook",
            "u-3",
            "gl-secret",
            &label(json!([{"title": "attestmr"}])),
        ),
    )
    .await;
    assert_eq!(v["status"], "ignored", "the label was already there");

    let ev = sink.events.lock().unwrap().clone();
    assert_eq!(ev.len(), 2);
    assert!(matches!(&ev[0], ForgeEvent::Comment { author, mr: 3, .. } if author == "bob"));
    assert_eq!(
        ev[1],
        ForgeEvent::Labeled {
            forge: "gitlab".into(),
            project: "acme/shop".into(),
            mr: 3,
            head_ref: "feat".into(),
            base_ref: "main".into()
        }
    );
}

#[tokio::test]
async fn api_requires_the_token_and_health_and_metrics_do_not() {
    let (app, _sink, _d) = server().await;
    let (status, _) = send(&app, Request::get("/api/runs").body(Body::empty()).unwrap()).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let (status, v) = send(
        &app,
        Request::get("/api/runs")
            .header("authorization", "Bearer api-token")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!((status, v), (StatusCode::OK, json!([])));
    let resp = app
        .clone()
        .oneshot(Request::get("/healthz").body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    send(
        &app,
        gh(
            "issue_comment",
            "d-9",
            &gh_comment("alice", "/attestmr run"),
            Some("sha256=00".into()),
        ),
    )
    .await;
    let resp = app
        .clone()
        .oneshot(Request::get("/metrics").body(Body::empty()).unwrap())
        .await
        .unwrap();
    let text = String::from_utf8(
        axum::body::to_bytes(resp.into_body(), 1 << 20)
            .await
            .unwrap()
            .to_vec(),
    )
    .unwrap();
    assert!(
        text.contains("attestmr_webhooks_rejected_total 1"),
        "{text}"
    );
}

#[tokio::test]
async fn approvals_from_both_forges() {
    let (app, sink, _d) = server().await;
    let review = |state: &str| {
        json!({"action": "submitted", "review": {"state": state, "user": {"login": "alice"}},
        "pull_request": {"number": 7}, "repository": {"full_name": "acme/shop"}})
    };
    let (_, v) = send(
        &app,
        gh("pull_request_review", "r-1", &review("commented"), None),
    )
    .await;
    assert_eq!(v["status"], "ignored", "only approvals count");
    send(
        &app,
        gh("pull_request_review", "r-2", &review("approved"), None),
    )
    .await;
    let mr = json!({"object_kind": "merge_request", "user": {"username": "bob"}, "project": {"path_with_namespace": "acme/shop"},
        "object_attributes": {"iid": 3, "action": "approved"}});
    send(&app, gl("Merge Request Hook", "u-9", "gl-secret", &mr)).await;
    let ev = sink.events.lock().unwrap().clone();
    assert_eq!(
        ev,
        vec![
            ForgeEvent::Approved {
                forge: "github".into(),
                project: "acme/shop".into(),
                mr: 7,
                by: "alice".into()
            },
            ForgeEvent::Approved {
                forge: "gitlab".into(),
                project: "acme/shop".into(),
                mr: 3,
                by: "bob".into()
            },
        ]
    );
}
