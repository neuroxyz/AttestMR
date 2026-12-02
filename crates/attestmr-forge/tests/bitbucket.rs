//! Bitbucket Cloud client request shapes against a mock server.
#![allow(clippy::unwrap_used, clippy::expect_used)] // Panicking is how a test fails.

use attestmr_forge::bitbucket::Bitbucket;
use attestmr_forge::{Forge, NewMr, StatusState};
use serde_json::{json, Value};
use wiremock::matchers::{header, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

fn body(r: &wiremock::Request) -> Value {
    serde_json::from_slice(&r.body).unwrap()
}

#[tokio::test]
async fn draft_pr_comments_status_reviewers_and_resolution() {
    let s = MockServer::start().await;
    let base = "/repositories/acme/shop";
    let ok = |v: Value| ResponseTemplate::new(201).set_body_json(v);
    Mock::given(method("POST")).and(path(format!("{base}/pullrequests"))).and(header("authorization", "Bearer bb-token"))
        .respond_with(ok(json!({"id": 9, "links": {"html": {"href": "https://bitbucket.org/acme/shop/pull-requests/9"}}})))
        .mount(&s).await;
    Mock::given(method("POST"))
        .and(path(format!("{base}/pullrequests/9/comments")))
        .respond_with(ok(json!({"id": 501})))
        .mount(&s)
        .await;
    Mock::given(method("GET"))
        .and(path(format!("{base}/pullrequests/9")))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({"title": "Export", "reviewers": [{"uuid": "{old}"}]})),
        )
        .mount(&s)
        .await;
    Mock::given(method("PUT"))
        .and(path(format!("{base}/pullrequests/9")))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({})))
        .mount(&s)
        .await;
    Mock::given(method("POST"))
        .and(path(format!("{base}/commit/h1/statuses/build")))
        .respond_with(ok(json!({})))
        .mount(&s)
        .await;
    let page2 = format!("{}{base}/pullrequests/9/comments?page=2", s.uri());
    Mock::given(method("GET")).and(path(format!("{base}/pullrequests/9/comments")))
        .and(wiremock::matchers::query_param("pagelen", "100"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"values": [
            {"id": 1, "content": {"raw": "/attestmr approve"}, "user": {"nickname": "alice"}},
            {"id": 2, "content": {"raw": "gone"}, "user": {"nickname": "bob"}, "deleted": true},
            {"id": 501, "content": {"raw": "finding"}, "user": {"nickname": "bot"}, "inline": {"path": "a.py", "to": 3}, "resolution": {"type": "resolved"}},
        ], "next": page2}))).mount(&s).await;
    Mock::given(method("GET")).and(path(format!("{base}/pullrequests/9/comments")))
        .and(wiremock::matchers::query_param("page", "2"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"values": [
            {"id": 502, "content": {"raw": "other"}, "user": {"nickname": "bot"}, "inline": {"path": "b.py", "to": 1}},
            {"id": 503, "content": {"raw": "reply"}, "user": {"nickname": "carol"}, "inline": {"path": "b.py", "to": 1}, "parent": {"id": 502}},
        ]}))).mount(&s).await;
    Mock::given(method("GET"))
        .and(path(format!("{base}/src/main/CODEOWNERS")))
        .respond_with(ResponseTemplate::new(200).set_body_string("* @team"))
        .mount(&s)
        .await;

    let bb = Bitbucket::new(Some(&s.uri()), "acme/shop", "bb-token".into()).unwrap();
    let mr = bb
        .open_draft(&NewMr {
            head: "attestmr/r1".into(),
            base: "main".into(),
            title: "Export".into(),
            body: "report".into(),
        })
        .await
        .unwrap();
    assert_eq!(
        (mr.number, mr.url.as_str()),
        (9, "https://bitbucket.org/acme/shop/pull-requests/9")
    );
    assert_eq!(
        bb.inline_comment(&mr, "src/a.py", 3, "finding")
            .await
            .unwrap(),
        501
    );
    bb.comment(&mr, "summary").await.unwrap();
    bb.set_status(
        "h1",
        StatusState::Failure,
        "attestmr/review",
        "2 blocking",
        None,
    )
    .await
    .unwrap();
    bb.request_reviewers(&mr, &["@557058:abc".into(), "{a-uuid}".into()])
        .await
        .unwrap();
    bb.mark_ready(&mr, "Export").await.unwrap();
    bb.add_labels(&mr, &["attestmr".into()]).await.unwrap();

    let comments = bb.comments(&mr).await.unwrap();
    assert_eq!(
        comments.iter().map(|c| c.id).collect::<Vec<_>>(),
        vec![1, 501, 502, 503],
        "deleted left out, pages followed"
    );
    assert_eq!(comments[0].author, "alice");
    assert_eq!(
        bb.thread_resolution(&mr).await.unwrap(),
        vec![(501, true), (502, false)]
    );
    assert!(bb.thumbs_down(&mr, 501).await.unwrap().is_empty());
    assert_eq!(
        bb.read_file("CODEOWNERS", "main").await.unwrap().as_deref(),
        Some("* @team")
    );
    assert_eq!(bb.read_file("missing", "main").await.unwrap(), None);

    let reqs = s.received_requests().await.unwrap();
    let find = |m: &str, p: &str, pred: &dyn Fn(&Value) -> bool| {
        reqs.iter()
            .filter(|r| r.method.as_str() == m && r.url.path() == p)
            .map(body)
            .find(|b| pred(b))
            .unwrap()
    };
    let pr = find("POST", &format!("{base}/pullrequests"), &|_| true);
    assert_eq!(pr["draft"], true);
    assert_eq!(pr["source"]["branch"]["name"], "attestmr/r1");
    assert_eq!(pr["destination"]["branch"]["name"], "main");
    let inline = find("POST", &format!("{base}/pullrequests/9/comments"), &|b| {
        b["inline"].is_object()
    });
    assert_eq!(inline["inline"], json!({"path": "src/a.py", "to": 3}));
    let status = find("POST", &format!("{base}/commit/h1/statuses/build"), &|_| {
        true
    });
    assert_eq!(
        (status["state"].as_str(), status["key"].as_str()),
        (Some("FAILED"), Some("attestmr-review"))
    );
    assert!(
        status["url"].is_string(),
        "Bitbucket shows a link with every status"
    );
    let reviewers = find("PUT", &format!("{base}/pullrequests/9"), &|b| {
        b["reviewers"].is_array()
    });
    assert_eq!(
        reviewers["reviewers"],
        json!([{"uuid": "{old}"}, {"account_id": "557058:abc"}, {"uuid": "{a-uuid}"}])
    );
    let ready = find("PUT", &format!("{base}/pullrequests/9"), &|b| {
        b.get("draft").is_some()
    });
    assert_eq!(ready["draft"], false);
}

#[test]
fn project_must_be_workspace_and_repo() {
    assert!(Bitbucket::new(None, "acme", "t".into()).is_err());
    assert!(Bitbucket::new(None, "acme/shop/x", "t".into()).is_err());
}
