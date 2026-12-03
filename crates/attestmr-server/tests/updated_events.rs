//! Merge requests opened or pushed to become `Updated`, which review mode acts on.
#![allow(clippy::unwrap_used, clippy::expect_used)] // Panicking is how a test fails.

use attestmr_server::events::{github, gitlab};
use attestmr_server::ForgeEvent;
use serde_json::json;

#[test]
fn github_opened_and_pushed_pull_requests_are_updates() {
    for action in ["opened", "synchronize", "reopened", "ready_for_review"] {
        let ev = github(
            "pull_request",
            &json!({"action": action, "number": 9, "repository": {"full_name": "acme/shop"},
                "pull_request": {"title": "Order totals", "body": "Totals per order.", "draft": false,
                    "head": {"ref": "feature/totals", "sha": "abc123"}, "base": {"ref": "main"}}}),
        );
        assert_eq!(
            ev,
            Some(ForgeEvent::Updated {
                forge: "github".into(),
                project: "acme/shop".into(),
                mr: 9,
                head_ref: "feature/totals".into(),
                base_ref: "main".into(),
                title: "Order totals".into(),
                description: "Totals per order.".into(),
                draft: false,
                head_sha: "abc123".into(),
            }),
            "{action}"
        );
    }
    // Edits to the title or description are not pushes.
    assert_eq!(
        github(
            "pull_request",
            &json!({"action": "edited", "number": 9, "repository": {"full_name": "acme/shop"},
                "pull_request": {"head": {"ref": "f"}, "base": {"ref": "main"}}}),
        ),
        None
    );
}

#[test]
fn gitlab_pushes_are_updates_and_edits_are_not() {
    let hook = |attrs: serde_json::Value| {
        gitlab(
            "Merge Request Hook",
            &json!({"project": {"path_with_namespace": "acme/shop"}, "object_attributes": attrs, "labels": []}),
        )
    };
    let pushed = hook(
        json!({"iid": 4, "action": "update", "oldrev": "abc", "title": "T",
        "description": "D", "source_branch": "f", "target_branch": "main", "draft": true}),
    );
    assert!(
        matches!(pushed, Some(ForgeEvent::Updated { mr: 4, draft: true, ref title, .. }) if title == "T"),
        "{pushed:?}"
    );
    let edited = hook(json!({"iid": 4, "action": "update", "title": "T2",
        "source_branch": "f", "target_branch": "main"}));
    assert_eq!(edited, None);
    let opened =
        hook(json!({"iid": 5, "action": "open", "source_branch": "f", "target_branch": "main"}));
    assert!(matches!(opened, Some(ForgeEvent::Updated { mr: 5, .. })));
}
