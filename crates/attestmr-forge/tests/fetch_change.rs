//! A merge request's head and base, fetched into an empty repository the
//! way the webhook server and forked pull requests need them.
#![allow(clippy::unwrap_used, clippy::expect_used)] // Panicking is how a test fails.

use std::path::Path;
use std::process::Command;

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .current_dir(dir)
        .args([
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@e",
            "-c",
            "commit.gpgsign=false",
        ])
        .args(args)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
}

#[tokio::test]
async fn a_pull_request_head_from_a_fork_ref_and_its_base_are_fetched() {
    let remote = tempfile::tempdir().unwrap();
    let r = remote.path();
    git(r, &["init", "-q", "-b", "main"]);
    std::fs::write(r.join("a.txt"), "base\n").unwrap();
    git(r, &["add", "-A"]);
    git(r, &["commit", "-qm", "base"]);
    let base_sha = git(r, &["rev-parse", "HEAD"]);
    // The forge keeps the fork's commit under refs/pull/7/head; no branch has it.
    git(r, &["checkout", "-q", "-b", "tmp"]);
    std::fs::write(r.join("a.txt"), "change\n").unwrap();
    git(r, &["commit", "-qam", "change"]);
    let head_sha = git(r, &["rev-parse", "HEAD"]);
    git(r, &["update-ref", "refs/pull/7/head", &head_sha]);
    git(r, &["checkout", "-q", "main"]);
    git(r, &["branch", "-D", "tmp"]);

    let local = tempfile::tempdir().unwrap();
    git(local.path(), &["init", "-q"]);
    let refspecs = attestmr_forge::push::change_refspecs(7, "refs/pull/7/head", "main");
    attestmr_forge::push::fetch(
        local.path(),
        &format!("file://{}", r.display()),
        &refspecs,
        "x-access-token",
        "secret-token",
    )
    .await
    .unwrap();
    let (head, base) = attestmr_forge::change_refs(7);
    assert_eq!(git(local.path(), &["rev-parse", &head]), head_sha);
    assert_eq!(git(local.path(), &["rev-parse", &base]), base_sha);
    // A fetch again after a push moves the refs.
    git(r, &["checkout", "-q", "--detach", &head_sha]);
    std::fs::write(r.join("a.txt"), "fixed\n").unwrap();
    git(r, &["commit", "-qam", "fix"]);
    let pushed = git(r, &["rev-parse", "HEAD"]);
    git(r, &["update-ref", "refs/pull/7/head", &pushed]);
    attestmr_forge::push::fetch(
        local.path(),
        &format!("file://{}", r.display()),
        &refspecs,
        "x-access-token",
        "secret-token",
    )
    .await
    .unwrap();
    assert_eq!(git(local.path(), &["rev-parse", &head]), pushed);
    // A failure never shows the token.
    let err = attestmr_forge::push::fetch(
        local.path(),
        "file:///nonexistent/repo",
        &refspecs,
        "x-access-token",
        "secret-token",
    )
    .await
    .unwrap_err()
    .to_string();
    assert!(!err.contains("secret-token"), "{err}");
}

/// Each forge reads the merge request from its API, then goes to git; the
/// mock serves no git, so reaching the fetch shows the details were read.
#[tokio::test]
async fn each_forge_reads_the_merge_request_before_fetching() {
    use attestmr_forge::{Forge, ForgeError, MrRef};
    use serde_json::json;
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};
    let mr = MrRef {
        number: 7,
        url: String::new(),
        node_id: None,
    };
    let local = tempfile::tempdir().unwrap();
    git(local.path(), &["init", "-q"]);
    let cases: Vec<(&str, serde_json::Value)> = vec![
        (
            "/repos/acme/shop/pulls/7",
            json!({"title": "T", "body": "D", "draft": false, "head": {"sha": "abc"}, "base": {"ref": "main"}}),
        ),
        (
            "/projects/acme%2Fshop/merge_requests/7",
            json!({"title": "T", "description": "D", "sha": "abc", "target_branch": "main"}),
        ),
        (
            "/repositories/acme/shop/pullrequests/7",
            json!({"title": "T", "description": "D", "source": {"commit": {"hash": "abc"}, "branch": {"name": "f"}}, "destination": {"branch": {"name": "main"}}}),
        ),
        (
            "/acme/web/_apis/git/repositories/shop/pullrequests/7",
            json!({"title": "T", "description": "D", "sourceRefName": "refs/heads/f", "targetRefName": "refs/heads/main", "lastMergeSourceCommit": {"commitId": "abc"}}),
        ),
    ];
    for (i, (at, body)) in cases.into_iter().enumerate() {
        let s = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path(at))
            .respond_with(ResponseTemplate::new(200).set_body_json(body))
            .mount(&s)
            .await;
        let forge: Box<dyn Forge> = match i {
            0 => Box::new(
                attestmr_forge::github::GitHub::new(
                    Some(&s.uri()),
                    "acme/shop",
                    attestmr_forge::github::GithubAuth::Token("t".into()),
                )
                .unwrap(),
            ),
            1 => Box::new(
                attestmr_forge::gitlab::GitLab::new(Some(&s.uri()), "acme/shop", "t".into())
                    .unwrap(),
            ),
            2 => Box::new(
                attestmr_forge::bitbucket::Bitbucket::new(Some(&s.uri()), "acme/shop", "t".into())
                    .unwrap(),
            ),
            _ => Box::new(
                attestmr_forge::azure::AzureDevOps::new(
                    Some(&s.uri()),
                    "acme/web/shop",
                    "t".into(),
                )
                .unwrap(),
            ),
        };
        let err = forge.fetch_change(local.path(), &mr).await.unwrap_err();
        assert!(
            matches!(err, ForgeError::Fetch(_)),
            "{}: {err}",
            forge.name()
        );
    }
}
