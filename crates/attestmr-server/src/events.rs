//! Webhook payloads reduced to the few events AttestMR acts on. Comment
//! bodies stay untrusted text: only `/attestmr` lines from the comment's
//! forge-authenticated author are acted on, and only by the command handler.

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// The label that asks AttestMR to run on a merge request.
pub const RUN_LABEL: &str = "attestmr";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum ForgeEvent {
    /// A comment containing at least one `/attestmr` command.
    Comment {
        forge: String,
        project: String,
        mr: u64,
        author: String,
        body: String,
    },
    /// The run label was added.
    Labeled {
        forge: String,
        project: String,
        mr: u64,
        head_ref: String,
        base_ref: String,
    },
    /// A person approved the merge request (GitHub review, or GitLab fully approved).
    Approved {
        forge: String,
        project: String,
        mr: u64,
        by: String,
    },
    /// Opened, reopened, marked ready or pushed to: what review mode reviews.
    Updated {
        forge: String,
        project: String,
        mr: u64,
        head_ref: String,
        base_ref: String,
        title: String,
        description: String,
        draft: bool,
        /// The head commit, when the event names it.
        head_sha: String,
    },
    /// Closed or merged by a person; feeds the precision study.
    Closed {
        forge: String,
        project: String,
        mr: u64,
        merged: bool,
    },
}

fn has_command(body: &str) -> bool {
    !attestmr_spec::parse_comment(body).is_empty()
}

/// `event` is the `X-GitHub-Event` header.
pub fn github(event: &str, payload: &Value) -> Option<ForgeEvent> {
    let project = payload
        .pointer("/repository/full_name")?
        .as_str()?
        .to_owned();
    match event {
        "issue_comment" => {
            // Issue comments on plain issues carry no pull_request key.
            if payload["action"] != "created" || payload.pointer("/issue/pull_request").is_none() {
                return None;
            }
            let body = payload.pointer("/comment/body")?.as_str()?.to_owned();
            has_command(&body).then(|| ForgeEvent::Comment {
                forge: "github".into(),
                project,
                mr: payload
                    .pointer("/issue/number")
                    .and_then(Value::as_u64)
                    .unwrap_or(0),
                author: payload
                    .pointer("/comment/user/login")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned(),
                body,
            })
        }
        "pull_request_review" => {
            let state = payload
                .pointer("/review/state")
                .and_then(Value::as_str)
                .unwrap_or("");
            (payload["action"] == "submitted" && state.eq_ignore_ascii_case("approved")).then(
                || ForgeEvent::Approved {
                    forge: "github".into(),
                    project,
                    mr: payload
                        .pointer("/pull_request/number")
                        .and_then(Value::as_u64)
                        .unwrap_or(0),
                    by: payload
                        .pointer("/review/user/login")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_owned(),
                },
            )
        }
        "pull_request" => {
            let pr = &payload["pull_request"];
            let mr = payload["number"].as_u64()?;
            match payload["action"].as_str()? {
                "labeled"
                    if payload.pointer("/label/name").and_then(Value::as_str)
                        == Some(RUN_LABEL) =>
                {
                    Some(ForgeEvent::Labeled {
                        forge: "github".into(),
                        project,
                        mr,
                        head_ref: pr.pointer("/head/ref")?.as_str()?.to_owned(),
                        base_ref: pr.pointer("/base/ref")?.as_str()?.to_owned(),
                    })
                }
                "opened" | "synchronize" | "reopened" | "ready_for_review" => {
                    Some(ForgeEvent::Updated {
                        forge: "github".into(),
                        project,
                        mr,
                        head_ref: pr.pointer("/head/ref")?.as_str()?.to_owned(),
                        base_ref: pr.pointer("/base/ref")?.as_str()?.to_owned(),
                        title: pr["title"].as_str().unwrap_or("").to_owned(),
                        description: pr["body"].as_str().unwrap_or("").to_owned(),
                        draft: pr["draft"] == true,
                        head_sha: pr
                            .pointer("/head/sha")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_owned(),
                    })
                }
                "closed" => Some(ForgeEvent::Closed {
                    forge: "github".into(),
                    project,
                    mr,
                    merged: pr["merged"] == true,
                }),
                _ => None,
            }
        }
        _ => None,
    }
}

/// `event` is the `X-Gitlab-Event` header ("Note Hook", "Merge Request Hook").
pub fn gitlab(event: &str, payload: &Value) -> Option<ForgeEvent> {
    let project = payload
        .pointer("/project/path_with_namespace")?
        .as_str()?
        .to_owned();
    let attrs = &payload["object_attributes"];
    match event {
        "Note Hook" => {
            if attrs["noteable_type"] != "MergeRequest" {
                return None;
            }
            let body = attrs["note"].as_str()?.to_owned();
            has_command(&body).then(|| ForgeEvent::Comment {
                forge: "gitlab".into(),
                project,
                mr: payload
                    .pointer("/merge_request/iid")
                    .and_then(Value::as_u64)
                    .unwrap_or(0),
                author: payload
                    .pointer("/user/username")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned(),
                body,
            })
        }
        "Merge Request Hook" => {
            let mr = attrs["iid"].as_u64()?;
            match attrs["action"].as_str()? {
                // "approved" fires once every required approver has approved.
                "approved" => Some(ForgeEvent::Approved {
                    forge: "gitlab".into(),
                    project,
                    mr,
                    by: payload
                        .pointer("/user/username")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_owned(),
                }),
                "merge" | "close" => Some(ForgeEvent::Closed {
                    forge: "gitlab".into(),
                    project,
                    mr,
                    merged: attrs["action"] == "merge",
                }),
                "update" | "open" => {
                    // Label changes arrive as updates; act only when the run label is newly added.
                    let names = |v: &Value| -> Vec<String> {
                        v.as_array()
                            .into_iter()
                            .flatten()
                            .filter_map(|l| l["title"].as_str().map(String::from))
                            .collect()
                    };
                    let now = names(&payload["labels"]);
                    let before = names(
                        payload
                            .pointer("/changes/labels/previous")
                            .unwrap_or(&Value::Null),
                    );
                    let added = now.iter().any(|l| l == RUN_LABEL)
                        && !before.iter().any(|l| l == RUN_LABEL);
                    let opened_with_label =
                        attrs["action"] == "open" && now.iter().any(|l| l == RUN_LABEL);
                    let head_ref = attrs["source_branch"].as_str().unwrap_or("").to_owned();
                    let base_ref = attrs["target_branch"].as_str().unwrap_or("").to_owned();
                    if added && (payload.pointer("/changes/labels").is_some() || opened_with_label)
                    {
                        return Some(ForgeEvent::Labeled {
                            forge: "gitlab".into(),
                            project,
                            mr,
                            head_ref,
                            base_ref,
                        });
                    }
                    // An update with `oldrev` is a push; other updates are edits.
                    (attrs["action"] == "open" || attrs["oldrev"].is_string()).then(|| {
                        ForgeEvent::Updated {
                            forge: "gitlab".into(),
                            project,
                            mr,
                            head_ref,
                            base_ref,
                            title: attrs["title"].as_str().unwrap_or("").to_owned(),
                            description: attrs["description"].as_str().unwrap_or("").to_owned(),
                            draft: attrs["draft"] == true || attrs["work_in_progress"] == true,
                            head_sha: attrs
                                .pointer("/last_commit/id")
                                .and_then(Value::as_str)
                                .unwrap_or("")
                                .to_owned(),
                        }
                    })
                }
                "reopen" => Some(ForgeEvent::Updated {
                    forge: "gitlab".into(),
                    project,
                    mr,
                    head_ref: attrs["source_branch"].as_str().unwrap_or("").to_owned(),
                    base_ref: attrs["target_branch"].as_str().unwrap_or("").to_owned(),
                    title: attrs["title"].as_str().unwrap_or("").to_owned(),
                    description: attrs["description"].as_str().unwrap_or("").to_owned(),
                    draft: attrs["draft"] == true,
                    head_sha: attrs
                        .pointer("/last_commit/id")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_owned(),
                }),
                _ => None,
            }
        }
        _ => None,
    }
}
