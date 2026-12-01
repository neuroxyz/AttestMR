//! GitLab client request shapes against a mock server.
#![allow(clippy::unwrap_used, clippy::expect_used)] // Panicking is how a test fails.

use attestmr_forge::gitlab::GitLab;
use attestmr_forge::{Forge, NewMr, StatusState};
use serde_json::{json, Value};
use wiremock::matchers::{header, method, path, query_param};
use wiremock::{Mock, MockServer, ResponseTemplate};

fn body(r: &wiremock::Request) -> Value {
    serde_json::from_slice(&r.body).unwrap()
}

#[tokio::test]
async fn draft_mr_discussion_status_reviewers_and_ready() {
    let s = MockServer::start().await;
    let base = "/projects/acme%2Fshop";
    let ok = |v: Value| ResponseTemplate::new(201).set_body_json(v);
    Mock::given(method("POST"))
        .and(path(format!("{base}/merge_requests")))
        .and(header("private-token", "glpat-test"))
        .respond_with(ok(
            json!({"iid": 3, "web_url": "https://gl.example/acme/shop/-/merge_requests/3"}),
        ))
        .mount(&s)
        .await;
    Mock::given(method("GET"))
        .and(path(format!("{base}/merge_requests/3")))
        .respond_with(ResponseTemplate::new(200).set_body_json(
            json!({"diff_refs": {"base_sha": "b1", "start_sha": "s1", "head_sha": "h1"}}),
        ))
        .mount(&s)
        .await;
    Mock::given(method("PUT"))
        .and(path(format!("{base}/merge_requests/3")))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({})))
        .mount(&s)
        .await;
    Mock::given(method("POST"))
        .and(path(format!("{base}/merge_requests/3/discussions")))
        .respond_with(ok(json!({"id": "d1", "notes": [{"id": 77}]})))
        .mount(&s)
        .await;
    Mock::given(method("POST"))
        .and(path(format!("{base}/merge_requests/3/notes")))
        .respond_with(ok(json!({"id": 78})))
        .mount(&s)
        .await;
    Mock::given(method("POST"))
        .and(path(format!("{base}/statuses/h1")))
        .respond_with(ok(json!({})))
        .mount(&s)
        .await;
    Mock::given(method("GET"))
        .and(path("/users"))
        .and(query_param("username", "alice"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(json!([{"id": 42, "username": "alice"}])),
        )
        .mount(&s)
        .await;
    // Free tier: approval rules are not available.
    Mock::given(method("POST"))
        .and(path(format!("{base}/merge_requests/3/approval_rules")))
        .respond_with(ResponseTemplate::new(403))
        .mount(&s)
        .await;
    Mock::given(method("GET")).and(path(format!("{base}/merge_requests/3/notes")))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!([
            {"id": 1, "body": "/attestmr approve", "author": {"username": "alice"}, "system": false},
            {"id": 2, "body": "added 1 commit", "author": {"username": "bot"}, "system": true}
        ]))).mount(&s).await;
    Mock::given(method("GET")).and(path(format!("{base}/merge_requests/3/notes/78/award_emoji")))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!([{"name": "thumbsdown", "user": {"username": "bob"}}, {"name": "rocket", "user": {"username": "eve"}}]))).mount(&s).await;

    let gl = GitLab::new(Some(&s.uri()), "acme/shop", "glpat-test".into()).unwrap();
    let mr = gl
        .open_draft(&NewMr {
            head: "attestmr/r1-x".into(),
            base: "main".into(),
            title: "feat: x".into(),
            body: "report".into(),
        })
        .await
        .unwrap();
    assert_eq!(mr.number, 3);
    assert_eq!(
        gl.inline_comment(&mr, "src/a.py", 9, "proof")
            .await
            .unwrap(),
        77
    );
    assert_eq!(gl.comment(&mr, "hi").await.unwrap(), 78);
    gl.set_status("h1", StatusState::Failure, "attestmr", "blocked", None)
        .await
        .unwrap();
    gl.request_reviewers(&mr, &["@alice".into()]).await.unwrap();
    gl.add_labels(&mr, &["attestmr".into(), "risk:high".into()])
        .await
        .unwrap();
    gl.mark_ready(&mr, "Draft: feat: x").await.unwrap();
    let comments = gl.comments(&mr).await.unwrap();
    assert_eq!(comments.len(), 1, "system notes are skipped");
    assert_eq!(comments[0].author, "alice");
    assert_eq!(gl.thumbs_down(&mr, 78).await.unwrap(), vec!["bob"]);

    let reqs = s.received_requests().await.unwrap();
    let posted = |p: &str| {
        reqs.iter()
            .filter(|r| r.url.path() == p && r.method.as_str() != "GET")
            .map(body)
            .collect::<Vec<_>>()
    };
    assert_eq!(
        posted(&format!("{base}/merge_requests"))[0]["title"],
        "Draft: feat: x"
    );
    let disc = &posted(&format!("{base}/merge_requests/3/discussions"))[0]["position"];
    assert_eq!(
        (
            disc["head_sha"].as_str(),
            disc["new_line"].as_u64(),
            disc["position_type"].as_str()
        ),
        (Some("h1"), Some(9), Some("text"))
    );
    assert_eq!(posted(&format!("{base}/statuses/h1"))[0]["state"], "failed");
    let puts = posted(&format!("{base}/merge_requests/3"));
    assert!(puts.iter().any(|b| b["reviewer_ids"] == json!([42])));
    assert!(puts.iter().any(|b| b["add_labels"] == "attestmr,risk:high"));
    assert!(
        puts.iter().any(|b| b["title"] == "feat: x"),
        "ready = title without Draft:"
    );
}

#[tokio::test]
async fn discussion_resolution_skips_unresolvable_notes() {
    let s = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/projects/acme%2Fshop/merge_requests/3/discussions"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!([
            {"id": "a", "notes": [{"id": 77, "resolvable": true, "resolved": true}]},
            {"id": "b", "notes": [{"id": 78, "resolvable": false}]},
            {"id": "c", "notes": [{"id": 79, "resolvable": true, "resolved": false}]}
        ])))
        .mount(&s)
        .await;
    let gl = GitLab::new(Some(&s.uri()), "acme/shop", "t".into()).unwrap();
    let mr = attestmr_forge::MrRef {
        number: 3,
        url: String::new(),
        node_id: None,
    };
    assert_eq!(
        gl.thread_resolution(&mr).await.unwrap(),
        vec![(77, true), (79, false)]
    );
}
