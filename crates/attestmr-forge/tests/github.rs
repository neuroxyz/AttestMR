//! GitHub client request shapes against a mock server.
#![allow(clippy::unwrap_used, clippy::expect_used)] // Panicking is how a test fails.

use attestmr_forge::github::{GitHub, GithubAuth};
use attestmr_forge::{Forge, MrRef, NewMr, StatusState};
use serde_json::{json, Value};
use wiremock::matchers::{header, method, path, query_param};
use wiremock::{Mock, MockServer, ResponseTemplate};

fn body(r: &wiremock::Request) -> Value {
    serde_json::from_slice(&r.body).unwrap()
}

#[tokio::test]
async fn draft_pr_comments_status_labels_reviewers_and_ready() {
    let s = MockServer::start().await;
    let ok = |v: Value| ResponseTemplate::new(201).set_body_json(v);
    Mock::given(method("POST")).and(path("/repos/acme/shop/pulls")).and(header("x-github-api-version", "2026-03-10")).and(header("authorization", "Bearer tok-123"))
        .respond_with(ok(json!({"number": 7, "html_url": "https://github.com/acme/shop/pull/7", "node_id": "PR_abc"}))).mount(&s).await;
    Mock::given(method("GET"))
        .and(path("/repos/acme/shop/pulls/7"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(json!({"head": {"sha": "deadbeef"}})),
        )
        .mount(&s)
        .await;
    Mock::given(method("POST"))
        .and(path("/repos/acme/shop/pulls/7/comments"))
        .respond_with(ok(json!({"id": 11})))
        .mount(&s)
        .await;
    Mock::given(method("POST"))
        .and(path("/repos/acme/shop/issues/7/comments"))
        .respond_with(ok(json!({"id": 12})))
        .mount(&s)
        .await;
    Mock::given(method("POST"))
        .and(path("/repos/acme/shop/issues/7/labels"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!([])))
        .mount(&s)
        .await;
    Mock::given(method("POST"))
        .and(path("/repos/acme/shop/statuses/deadbeef"))
        .respond_with(ok(json!({})))
        .mount(&s)
        .await;
    Mock::given(method("POST"))
        .and(path("/repos/acme/shop/pulls/7/requested_reviewers"))
        .respond_with(ok(json!({})))
        .mount(&s)
        .await;
    Mock::given(method("POST"))
        .and(path("/graphql"))
        .respond_with(ResponseTemplate::new(200).set_body_json(
            json!({"data": {"markPullRequestReadyForReview": {"pullRequest": {"isDraft": false}}}}),
        ))
        .mount(&s)
        .await;
    Mock::given(method("GET"))
        .and(path("/repos/acme/shop/issues/comments/12/reactions"))
        .and(query_param("content", "-1"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!([{"content": "-1", "user": {"login": "alice"}}])),
        )
        .mount(&s)
        .await;

    let gh = GitHub::new(
        Some(&s.uri()),
        "acme/shop",
        GithubAuth::Token("tok-123".into()),
    )
    .unwrap();
    let mr = gh
        .open_draft(&NewMr {
            head: "attestmr/r1-x".into(),
            base: "main".into(),
            title: "feat: x".into(),
            body: "report".into(),
        })
        .await
        .unwrap();
    assert_eq!(
        mr,
        MrRef {
            number: 7,
            url: "https://github.com/acme/shop/pull/7".into(),
            node_id: Some("PR_abc".into())
        }
    );
    assert_eq!(
        gh.inline_comment(&mr, "src/a.py", 14, "proof")
            .await
            .unwrap(),
        11
    );
    assert_eq!(gh.comment(&mr, "hello").await.unwrap(), 12);
    gh.add_labels(&mr, &["attestmr".into()]).await.unwrap();
    gh.set_status(
        "deadbeef",
        StatusState::Failure,
        "attestmr",
        "1 proven finding",
        Some("https://x"),
    )
    .await
    .unwrap();
    gh.request_reviewers(&mr, &["@alice".into(), "@acme/payments".into()])
        .await
        .unwrap();
    gh.mark_ready(&mr, "feat: x").await.unwrap();
    assert_eq!(gh.thumbs_down(&mr, 12).await.unwrap(), vec!["alice"]);

    let reqs = s.received_requests().await.unwrap();
    let find = |p: &str, m: &str| {
        reqs.iter()
            .find(|r| r.url.path() == p && r.method.as_str() == m)
            .unwrap()
    };
    assert_eq!(body(find("/repos/acme/shop/pulls", "POST"))["draft"], true);
    let inline = body(find("/repos/acme/shop/pulls/7/comments", "POST"));
    assert_eq!(
        (
            inline["commit_id"].as_str(),
            inline["line"].as_u64(),
            inline["side"].as_str()
        ),
        (Some("deadbeef"), Some(14), Some("RIGHT"))
    );
    assert_eq!(
        body(find("/repos/acme/shop/statuses/deadbeef", "POST"))["state"],
        "failure"
    );
    let rr = body(find("/repos/acme/shop/pulls/7/requested_reviewers", "POST"));
    assert_eq!(
        (rr["reviewers"].clone(), rr["team_reviewers"].clone()),
        (json!(["alice"]), json!(["payments"]))
    );
    assert!(body(find("/graphql", "POST"))["query"]
        .as_str()
        .unwrap()
        .contains("markPullRequestReadyForReview"));
    assert!(reqs.iter().all(|r| r.headers.get("user-agent").is_some()));
}

#[tokio::test]
async fn github_app_tokens_are_fetched_and_cached() {
    let s = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/repos/acme/shop/installation"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"id": 99})))
        .mount(&s)
        .await;
    Mock::given(method("POST"))
        .and(path("/app/installations/99/access_tokens"))
        .respond_with(ResponseTemplate::new(201).set_body_json(
            json!({"token": "ghs_installation", "expires_at": "2099-01-01T00:00:00Z"}),
        ))
        .mount(&s)
        .await;
    Mock::given(method("POST"))
        .and(path("/repos/acme/shop/issues/1/comments"))
        .and(header("authorization", "Bearer ghs_installation"))
        .respond_with(ResponseTemplate::new(201).set_body_json(json!({"id": 5})))
        .mount(&s)
        .await;
    // A throwaway key generated per run, so no private key lives in the repository.
    let dir = std::env::temp_dir().join(format!("pg-test-key-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let key = dir.join("app.pem");
    let generated = std::process::Command::new("openssl")
        .args(["genrsa", "-out"])
        .arg(&key)
        .arg("2048")
        .output();
    if !generated.is_ok_and(|o| o.status.success()) {
        return eprintln!("skipping: openssl not available to generate a test key");
    }
    let pem = std::fs::read_to_string(&key).unwrap();
    std::fs::remove_dir_all(&dir).unwrap();
    let gh = GitHub::new(
        Some(&s.uri()),
        "acme/shop",
        GithubAuth::App {
            client_id: "Iv1.test".into(),
            private_key_pem: pem,
            installation_id: None,
        },
    )
    .unwrap();
    let mr = MrRef {
        number: 1,
        url: String::new(),
        node_id: None,
    };
    gh.comment(&mr, "a").await.unwrap();
    gh.comment(&mr, "b").await.unwrap();
    // As an App, statuses are check runs with a summary.
    Mock::given(method("POST"))
        .and(path("/repos/acme/shop/check-runs"))
        .respond_with(ResponseTemplate::new(201).set_body_json(json!({"id": 1})))
        .mount(&s)
        .await;
    gh.set_status(
        "abc123",
        StatusState::Failure,
        "attestmr",
        "blocked: 1 proven finding",
        Some("https://x"),
    )
    .await
    .unwrap();
    let reqs = s.received_requests().await.unwrap();
    assert_eq!(
        reqs.iter()
            .filter(|r| r.url.path().ends_with("/access_tokens"))
            .count(),
        1,
        "token is cached"
    );
    let jwt = reqs
        .iter()
        .find(|r| r.url.path().ends_with("/installation"))
        .unwrap()
        .headers
        .get("authorization")
        .unwrap()
        .to_str()
        .unwrap()
        .to_owned();
    assert!(
        jwt.starts_with("Bearer ey"),
        "a JWT authenticates as the app"
    );
}

#[test]
fn no_merge_endpoint_anywhere_in_the_forge_clients() {
    let src = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    for entry in std::fs::read_dir(src).unwrap().flatten() {
        let text = std::fs::read_to_string(entry.path()).unwrap();
        for forbidden in [
            "/merge\"",
            "/merge`",
            "/merge\\\"",
            "pulls/{}/merge",
            "/merge?",
            "mergePullRequest",
            "enablePullRequestAutoMerge",
            "merge_when_pipeline_succeeds",
            "auto_merge",
            "/merges",
            // Azure DevOps merges by completing a pull request or setting auto-complete.
            "completionOptions",
            "autoCompleteSetBy",
        ] {
            assert!(
                !text.contains(forbidden),
                "{} contains {forbidden:?}: AttestMR never merges",
                entry.path().display()
            );
        }
    }
}

#[tokio::test]
async fn review_thread_resolution_comes_from_graphql() {
    let s = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/graphql"))
        .respond_with(ResponseTemplate::new(200).set_body_json(
            json!({"data": {"repository": {"pullRequest": {"reviewThreads": {"nodes": [
                {"isResolved": true, "comments": {"nodes": [{"databaseId": 11}]}},
                {"isResolved": false, "comments": {"nodes": [{"databaseId": 12}]}}
            ]}}}}}),
        ))
        .mount(&s)
        .await;
    let gh = GitHub::new(Some(&s.uri()), "acme/shop", GithubAuth::Token("t".into())).unwrap();
    let mr = MrRef {
        number: 7,
        url: String::new(),
        node_id: None,
    };
    assert_eq!(
        gh.thread_resolution(&mr).await.unwrap(),
        vec![(11, true), (12, false)]
    );
    let reqs = s.received_requests().await.unwrap();
    let body: serde_json::Value = serde_json::from_slice(&reqs[0].body).unwrap();
    assert_eq!(
        body["variables"],
        json!({"owner": "acme", "name": "shop", "number": 7})
    );
}

#[test]
fn the_azure_client_never_completes_a_pull_request() {
    let src = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/azure.rs");
    let text = std::fs::read_to_string(src).unwrap();
    // Setting a pull request's status to completed is Azure's merge.
    assert!(!text.contains("\"completed\""), "AttestMR never merges");
}
