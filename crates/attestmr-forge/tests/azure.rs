//! Azure DevOps client request shapes against a mock server.
#![allow(clippy::unwrap_used, clippy::expect_used)] // Panicking is how a test fails.

use attestmr_forge::azure::AzureDevOps;
use attestmr_forge::{Forge, NewMr, StatusState};
use base64::Engine;
use serde_json::{json, Value};
use wiremock::matchers::{header, method, path, query_param};
use wiremock::{Mock, MockServer, ResponseTemplate};

fn body(r: &wiremock::Request) -> Value {
    serde_json::from_slice(&r.body).unwrap()
}

#[tokio::test]
async fn draft_pr_threads_labels_status_reviewers_and_resolution() {
    let s = MockServer::start().await;
    let base = "/acme/Shop%20Web/_apis/git/repositories/shop";
    let ok = |v: Value| ResponseTemplate::new(201).set_body_json(v);
    let auth = format!(
        "Basic {}",
        base64::engine::general_purpose::STANDARD.encode(":ado-pat")
    );
    Mock::given(method("POST"))
        .and(path(format!("{base}/pullrequests")))
        .and(query_param("api-version", "7.1"))
        .and(header("authorization", auth.as_str()))
        .respond_with(ok(json!({"pullRequestId": 22})))
        .mount(&s)
        .await;
    Mock::given(method("PATCH"))
        .and(path(format!("{base}/pullrequests/22")))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({})))
        .mount(&s)
        .await;
    Mock::given(method("POST"))
        .and(path(format!("{base}/pullrequests/22/threads")))
        .respond_with(ok(json!({"id": 31})))
        .mount(&s)
        .await;
    Mock::given(method("POST"))
        .and(path(format!("{base}/pullrequests/22/labels")))
        .respond_with(ok(json!({})))
        .mount(&s)
        .await;
    Mock::given(method("POST"))
        .and(path(format!("{base}/commits/h1/statuses")))
        .respond_with(ok(json!({})))
        .mount(&s)
        .await;
    Mock::given(method("PUT"))
        .and(path(format!(
            "{base}/pullrequests/22/reviewers/19d9411e-9a34-45bb-b985-d24d9d87c0c9"
        )))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({})))
        .mount(&s)
        .await;
    Mock::given(method("GET")).and(path(format!("{base}/pullrequests/22/threads")))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"value": [
            {"id": 30, "status": "active", "comments": [
                {"id": 1, "content": "/attestmr approve", "commentType": "text", "author": {"uniqueName": "alice@acme.com"}},
                {"id": 2, "content": "+1", "commentType": "text", "author": {"uniqueName": "bob@acme.com"}}]},
            {"id": 31, "status": "fixed", "threadContext": {"filePath": "/a.py"}, "comments": [
                {"id": 1, "content": "finding", "commentType": "text", "author": {"uniqueName": "bot"}}]},
            {"id": 32, "status": "active", "threadContext": {"filePath": "/b.py"}, "comments": [
                {"id": 1, "content": "other", "commentType": "text", "author": {"uniqueName": "bot"}}]},
            {"id": 33, "comments": [{"id": 1, "content": "Policy updated", "commentType": "system", "author": {"uniqueName": "sys"}}]}
        ]}))).mount(&s).await;
    Mock::given(method("GET"))
        .and(path(format!("{base}/items")))
        .and(query_param("path", "/CODEOWNERS"))
        .and(query_param("versionDescriptor.versionType", "branch"))
        .respond_with(ResponseTemplate::new(200).set_body_string("* @team"))
        .mount(&s)
        .await;

    let ado = AzureDevOps::new(Some(&s.uri()), "acme/Shop Web/shop", "ado-pat".into()).unwrap();
    let long = "y".repeat(6000);
    let mr = ado
        .open_draft(&NewMr {
            head: "attestmr/r1".into(),
            base: "main".into(),
            title: "Export".into(),
            body: long,
        })
        .await
        .unwrap();
    assert_eq!(mr.number, 22);
    assert_eq!(
        mr.url,
        format!("{}/acme/Shop%20Web/_git/shop/pullrequest/22", s.uri())
    );
    assert_eq!(
        ado.inline_comment(&mr, "src/a.py", 5, "finding")
            .await
            .unwrap(),
        31
    );
    ado.comment(&mr, "summary").await.unwrap();
    ado.add_labels(&mr, &["attestmr".into(), "risk-high".into()])
        .await
        .unwrap();
    ado.set_status(
        "h1",
        StatusState::Success,
        "attestmr/review",
        "ready",
        Some("https://x/runs/1"),
    )
    .await
    .unwrap();
    // A GUID needs no lookup; a name cannot be resolved off dev.azure.com and is skipped.
    ado.request_reviewers(
        &mr,
        &[
            "19d9411e-9a34-45bb-b985-d24d9d87c0c9".into(),
            "carol".into(),
        ],
    )
    .await
    .unwrap();
    ado.mark_ready(&mr, "Export").await.unwrap();

    let comments = ado.comments(&mr).await.unwrap();
    assert_eq!(
        comments.iter().map(|c| c.body.as_str()).collect::<Vec<_>>(),
        vec!["/attestmr approve", "finding", "other", "+1"]
    );
    assert_eq!(comments[0].id, 30);
    assert_eq!(comments[0].author, "alice@acme.com");
    assert_eq!(
        ado.thread_resolution(&mr).await.unwrap(),
        vec![(31, true), (32, false)]
    );
    assert_eq!(
        ado.read_file("CODEOWNERS", "main")
            .await
            .unwrap()
            .as_deref(),
        Some("* @team")
    );
    assert_eq!(ado.read_file("missing", "main").await.unwrap(), None);

    let reqs = s.received_requests().await.unwrap();
    let all = |m: &str, p: &str| -> Vec<Value> {
        reqs.iter()
            .filter(|r| r.method.as_str() == m && r.url.path() == p)
            .map(body)
            .collect()
    };
    let pr = &all("POST", &format!("{base}/pullrequests"))[0];
    assert_eq!(
        (
            pr["sourceRefName"].as_str(),
            pr["targetRefName"].as_str(),
            pr["isDraft"].as_bool()
        ),
        (
            Some("refs/heads/attestmr/r1"),
            Some("refs/heads/main"),
            Some(true)
        )
    );
    assert_eq!(pr["description"].as_str().unwrap().chars().count(), 4000);
    let threads = all("POST", &format!("{base}/pullrequests/22/threads"));
    assert_eq!(
        threads[0]["threadContext"],
        json!({"filePath": "/src/a.py", "rightFileStart": {"line": 5, "offset": 1}, "rightFileEnd": {"line": 5, "offset": 1}})
    );
    assert!(threads[1].get("threadContext").is_none());
    assert_eq!(
        all("POST", &format!("{base}/pullrequests/22/labels")).len(),
        2
    );
    let status = &all("POST", &format!("{base}/commits/h1/statuses"))[0];
    assert_eq!(status["state"], "succeeded");
    assert_eq!(status["context"]["name"], "attestmr/review");
    let reviewer = &all(
        "PUT",
        &format!("{base}/pullrequests/22/reviewers/19d9411e-9a34-45bb-b985-d24d9d87c0c9"),
    )[0];
    assert_eq!(reviewer["isRequired"], true);
    assert!(all("PATCH", &format!("{base}/pullrequests/22"))
        .iter()
        .any(|b| b["isDraft"] == false));
}

#[test]
fn project_must_have_three_parts() {
    assert!(AzureDevOps::new(None, "acme/shop", "t".into()).is_err());
    assert!(AzureDevOps::new(None, "acme//shop", "t".into()).is_err());
}
