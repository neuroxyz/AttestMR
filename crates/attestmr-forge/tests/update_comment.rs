//! Editing a posted comment, on each forge: review mode keeps one review
//! comment per merge request and edits it on every push.
#![allow(clippy::unwrap_used, clippy::expect_used)] // Panicking is how a test fails.

use attestmr_forge::azure::AzureDevOps;
use attestmr_forge::bitbucket::Bitbucket;
use attestmr_forge::github::{GitHub, GithubAuth};
use attestmr_forge::gitlab::GitLab;
use attestmr_forge::{Forge, MrRef};
use serde_json::{json, Value};
use wiremock::matchers::{body_json, method, path, query_param};
use wiremock::{Mock, MockServer, ResponseTemplate};

fn mr(n: u64) -> MrRef {
    MrRef {
        number: n,
        url: String::new(),
        node_id: None,
    }
}

async fn expect(s: &MockServer, verb: &str, at: &str, body: Value) {
    Mock::given(method(verb))
        .and(path(at))
        .and(body_json(body))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({})))
        .expect(1)
        .mount(s)
        .await;
}

#[tokio::test]
async fn each_forge_edits_a_comment_in_place() {
    let s = MockServer::start().await;
    expect(
        &s,
        "PATCH",
        "/repos/acme/shop/issues/comments/55",
        json!({"body": "new"}),
    )
    .await;
    GitHub::new(Some(&s.uri()), "acme/shop", GithubAuth::Token("t".into()))
        .unwrap()
        .update_comment(&mr(7), 55, "new")
        .await
        .unwrap();

    let s = MockServer::start().await;
    expect(
        &s,
        "PUT",
        "/projects/acme%2Fshop/merge_requests/3/notes/91",
        json!({"body": "new"}),
    )
    .await;
    GitLab::new(Some(&s.uri()), "acme/shop", "t".into())
        .unwrap()
        .update_comment(&mr(3), 91, "new")
        .await
        .unwrap();

    let s = MockServer::start().await;
    expect(
        &s,
        "PUT",
        "/repositories/acme/shop/pullrequests/4/comments/12",
        json!({"content": {"raw": "new"}}),
    )
    .await;
    Bitbucket::new(Some(&s.uri()), "acme/shop", "t".into())
        .unwrap()
        .update_comment(&mr(4), 12, "new")
        .await
        .unwrap();

    // Azure: a thread's first comment, and a reply (thread << 20 | comment).
    let s = MockServer::start().await;
    let base = "/acme/web/_apis/git/repositories/shop/pullrequests/22/threads";
    Mock::given(method("PATCH"))
        .and(path(format!("{base}/31/comments/1")))
        .and(query_param("api-version", "7.1"))
        .and(body_json(json!({"content": "new"})))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({})))
        .expect(1)
        .mount(&s)
        .await;
    Mock::given(method("PATCH"))
        .and(path(format!("{base}/31/comments/2")))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({})))
        .expect(1)
        .mount(&s)
        .await;
    let ado = AzureDevOps::new(Some(&s.uri()), "acme/web/shop", "t".into()).unwrap();
    ado.update_comment(&mr(22), 31, "new").await.unwrap();
    ado.update_comment(&mr(22), (31 << 20) | 2, "new")
        .await
        .unwrap();
}
