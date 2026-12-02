//! What happened after merge: production incidents linked back to the
//! merge requests that introduced the failing code, and whether AttestMR
//! flagged them. This is the ground truth review tools rarely measure:
//! "of the merged changes that caused incidents, how many did we flag?"
//!
//! An incident is a title plus stack frames (file and line). Each frame is
//! blamed to the commit that last changed that line; the commit is matched
//! to the AttestMR run whose branch contained it.

use std::path::Path;

use attestmr_core::{RunId, StepKind, Store};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::LearnError;

pub const INCIDENT_EVENT: &str = "incident.linked";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Incident {
    /// Where it came from: `sentry`, `manual`, or a tool name.
    pub source: String,
    pub id: String,
    pub title: String,
    pub url: Option<String>,
    /// (file relative to the repository, line), innermost first.
    pub frames: Vec<(String, u32)>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Linked {
    pub incident: String,
    pub title: String,
    pub run: String,
    pub commit: String,
    pub file: String,
    pub line: u32,
    /// AttestMR reported a finding within three lines of the failing one.
    pub flagged: bool,
}

fn git(repo: &Path, args: &[&str]) -> Option<String> {
    let out = std::process::Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(args)
        .output()
        .ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).trim().to_owned())
}

/// The commit that last changed `file:line` at HEAD.
fn blame(repo: &Path, file: &str, line: u32) -> Option<String> {
    let out = git(
        repo,
        &[
            "blame",
            "--porcelain",
            "-L",
            &format!("{line},{line}"),
            "HEAD",
            "--",
            file,
        ],
    )?;
    out.split_whitespace()
        .next()
        .filter(|s| s.len() == 40)
        .map(String::from)
}

/// Every finding location a run reported: review, cheating, security.
fn finding_locations(run: &attestmr_core::Run) -> Vec<(String, u32, u32)> {
    let mut out = Vec::new();
    let out_of = |k: StepKind| {
        run.step(k)
            .and_then(|s| s.output.clone())
            .unwrap_or(Value::Null)
    };
    for t in out_of(StepKind::Review)["findings"]
        .as_array()
        .into_iter()
        .flatten()
    {
        for m in t["members"].as_array().into_iter().flatten() {
            let l = &m["finding"]["location"];
            if let (Some(f), Some(a), Some(b)) = (
                l["file"].as_str(),
                l["start_line"].as_u64(),
                l["end_line"].as_u64(),
            ) {
                out.push((f.to_owned(), a as u32, b as u32));
            }
        }
    }
    for f in out_of(StepKind::CheatCheck)["findings"]
        .as_array()
        .into_iter()
        .flatten()
    {
        if let (Some(file), Some(a), Some(b)) = (
            f["file"].as_str(),
            f["lines"][0].as_u64(),
            f["lines"][1].as_u64(),
        ) {
            out.push((file.to_owned(), a as u32, b as u32));
        }
    }
    for f in out_of(StepKind::Security)["findings"]
        .as_array()
        .into_iter()
        .flatten()
    {
        if let (Some(file), Some(l)) = (f["file"].as_str(), f["line"].as_u64()) {
            out.push((file.to_owned(), l as u32, l as u32));
        }
    }
    out
}

/// Links `incident` to the runs that introduced its failing lines, records
/// each link on its run, and returns them.
pub async fn link(
    store: &Store,
    repo: &Path,
    incident: &Incident,
) -> Result<Vec<Linked>, LearnError> {
    let repo_key = repo
        .canonicalize()
        .unwrap_or_else(|_| repo.to_path_buf())
        .display()
        .to_string();
    let mut runs: Vec<(RunId, attestmr_core::Run)> = Vec::new();
    for (id, _, _) in store.list_runs(u32::MAX).await? {
        let run = store.load_run(id).await?;
        if run.repo == repo_key || run.repo == repo.display().to_string() {
            runs.push((id, run));
        }
    }
    let mut out = Vec::new();
    for (file, line) in &incident.frames {
        let Some(commit) = blame(repo, file, *line) else {
            continue;
        };
        for (id, run) in &runs {
            let Some(branch) = run
                .step(StepKind::Code)
                .and_then(|s| s.output.as_ref())
                .and_then(|o| o["branch"].as_str().map(String::from))
            else {
                continue;
            };
            // The run introduced the commit: on its branch, not on its base.
            let on_branch = git(repo, &["merge-base", "--is-ancestor", &commit, &branch]).is_some();
            let on_base = git(
                repo,
                &["merge-base", "--is-ancestor", &commit, &run.base_ref],
            )
            .is_some();
            if !on_branch || on_base {
                continue;
            }
            let flagged = finding_locations(run)
                .iter()
                .any(|(f, a, b)| f == file && *a <= line + 3 && *b + 3 >= *line);
            let l = Linked {
                incident: incident.id.clone(),
                title: incident.title.clone(),
                run: id.to_string(),
                commit: commit.clone(),
                file: file.clone(),
                line: *line,
                flagged,
            };
            let already = store
                .events_of_kind(*id, INCIDENT_EVENT)
                .await?
                .iter()
                .any(|e| e.payload["incident"] == Value::String(l.incident.clone()));
            if !already {
                let payload =
                    serde_json::to_value(&l).map_err(|e| LearnError::Other(e.to_string()))?;
                store
                    .append_event(*id, None, INCIDENT_EVENT, &payload)
                    .await?;
            }
            out.push(l);
        }
    }
    Ok(out)
}

/// Stack frames of the latest event of a Sentry issue, application frames
/// only, innermost first, with paths made relative to the repository.
pub fn sentry_frames(event: &Value, repo_files: &[String]) -> Vec<(String, u32)> {
    let mut frames = Vec::new();
    for entry in event["entries"].as_array().into_iter().flatten() {
        if entry["type"] != "exception" {
            continue;
        }
        for v in entry["data"]["values"].as_array().into_iter().flatten() {
            for f in v["stacktrace"]["frames"]
                .as_array()
                .into_iter()
                .flatten()
                .rev()
            {
                if f["inApp"] == Value::Bool(false) {
                    continue;
                }
                let (Some(path), Some(line)) = (
                    f["filename"].as_str().or_else(|| f["absPath"].as_str()),
                    f["lineNo"].as_u64(),
                ) else {
                    continue;
                };
                // Deployed paths differ from repository paths; match by suffix.
                let path = path.trim_start_matches("./").trim_start_matches('/');
                if let Some(rel) = repo_files
                    .iter()
                    .filter(|r| path.ends_with(r.as_str()) || r.ends_with(path))
                    .max_by_key(|r| r.len())
                {
                    frames.push((rel.clone(), line as u32));
                }
            }
        }
    }
    frames
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sentry_frames_map_to_repository_files() {
        let event = serde_json::json!({"entries": [{"type": "exception", "data": {"values": [{"stacktrace": {"frames": [
            {"filename": "/usr/lib/python3/site-packages/requests/api.py", "lineNo": 10, "inApp": false},
            {"filename": "/app/src/billing/fees.py", "lineNo": 42, "inApp": true},
            {"filename": "/app/src/billing/api.py", "lineNo": 7, "inApp": true}
        ]}}]}}]});
        let files = vec![
            "src/billing/fees.py".to_owned(),
            "src/billing/api.py".to_owned(),
        ];
        assert_eq!(
            sentry_frames(&event, &files),
            vec![
                ("src/billing/api.py".to_owned(), 7),
                ("src/billing/fees.py".to_owned(), 42)
            ]
        );
    }
}
