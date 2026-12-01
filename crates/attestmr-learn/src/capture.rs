//! Verdict capture: what was posted, and what people did about it.
//!
//! Everything is read from the run's events and step outputs and written
//! back as events, so verdicts are auditable and a sync can run any number
//! of times (after a webhook, on a schedule, or by hand) with the same result.

use std::collections::BTreeMap;
use std::path::Path;

use async_trait::async_trait;
use attestmr_core::{
    Event, Run, RunId, StepContext, StepError, StepHandler, StepKind, StepOutcome, Store,
};
use attestmr_security::gate::DISMISS_EVENT;
use serde_json::{json, Value};

use crate::verdict::{infer, path_pattern, Decision, Posted, Signals, VerdictRecord};
use crate::LearnError;

pub const POSTED_EVENT: &str = "learn.posted";
pub const VERDICT_EVENT: &str = "learn.verdict";
pub const ACCEPT_EVENT: &str = "learn.accepted";
/// Written when the forge reports the merge request merged or closed.
pub const CLOSED_EVENT: &str = "forge.closed";
const INLINE_EVENT: &str = "forge.inline";
const MR_EVENT: &str = "forge.mr";

/// Reactions on posted comments, supplied by the forge client.
#[async_trait]
pub trait Reactions: Send + Sync {
    async fn thumbs_down(&self, mr: u64, comment_id: u64) -> Result<Vec<String>, String>;
    /// (comment id, resolved) for every resolvable thread on the merge request.
    async fn resolutions(&self, _mr: u64) -> Result<Vec<(u64, bool)>, String> {
        Ok(Vec::new())
    }
}

pub async fn record_accept(
    store: &Store,
    run: RunId,
    finding: &str,
    by: &str,
) -> Result<(), LearnError> {
    store
        .append_event(
            run,
            None,
            ACCEPT_EVENT,
            &json!({ "finding": finding, "by": by }),
        )
        .await?;
    Ok(())
}

fn git(repo: &Path, args: &[&str]) -> Option<String> {
    let out = std::process::Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(["-c", "core.hooksPath=/dev/null"])
        .args(args)
        .output()
        .ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).trim().to_owned())
}

/// The work branch as the forge last saw it: the remote-tracking ref when
/// present (people may push fixes there), else the local branch.
fn branch_head(repo: &Path, run: &Run) -> Option<String> {
    let branch = run.step(StepKind::Code)?.output.as_ref()?["branch"]
        .as_str()?
        .to_owned();
    git(
        repo,
        &[
            "rev-parse",
            "--verify",
            "-q",
            &format!("refs/remotes/origin/{branch}"),
        ],
    )
    .or_else(|| {
        git(
            repo,
            &[
                "rev-parse",
                "--verify",
                "-q",
                &format!("refs/heads/{branch}"),
            ],
        )
    })
}

fn role_of(reviewer: &str) -> &'static str {
    if reviewer.eq_ignore_ascii_case("B") {
        "reviewer_b"
    } else {
        "reviewer_a"
    }
}

/// Posted findings, from the review output and the inline-comment events.
pub fn posted_from(run: &Run, events: &[Event], head_sha: &str) -> Vec<Posted> {
    let review = run
        .step(StepKind::Review)
        .and_then(|s| s.output.clone())
        .unwrap_or_default();
    let by_id: BTreeMap<&str, &Value> = review["findings"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|f| Some((f["id"].as_str()?, f)))
        .collect();
    let mut models: BTreeMap<String, String> = BTreeMap::new();
    for e in events
        .iter()
        .filter(|e| e.kind == attestmr_core::store::kinds::LLM_USAGE)
    {
        if let (Some(role), Some(model)) = (e.payload["role"].as_str(), e.payload["model"].as_str())
        {
            models.insert(role.to_owned(), model.to_owned());
        }
    }
    let risk_band = run
        .step(StepKind::Risk)
        .and_then(|s| {
            s.output
                .as_ref()
                .and_then(|o| o["route"].as_str().map(String::from))
        })
        .unwrap_or_else(|| "unknown".into());
    let mut out = Vec::new();
    for e in events.iter().filter(|e| e.kind == INLINE_EVENT) {
        let Some(id) = e.payload["id"].as_str() else {
            continue;
        };
        let Some(f) = by_id.get(id) else { continue };
        let lead = &f["members"][0];
        let reviewer = role_of(lead["reviewer"].as_str().unwrap_or("A"));
        let file = lead
            .pointer("/finding/location/file")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        out.push(Posted {
            finding: id.to_owned(),
            comment_id: e.payload["comment_id"].as_u64().unwrap_or(0),
            tier: f["tier"].as_str().unwrap_or("").to_owned(),
            category: f["category"].as_str().unwrap_or("").to_owned(),
            proof_type: f
                .pointer("/proof/type")
                .or_else(|| lead.pointer("/finding/proof/type"))
                .and_then(Value::as_str)
                .unwrap_or("None")
                .to_owned(),
            reviewer: reviewer.to_owned(),
            model: models
                .get(reviewer)
                .cloned()
                .unwrap_or_else(|| "unknown".into()),
            risk_band: risk_band.clone(),
            line: lead
                .pointer("/finding/location/start_line")
                .and_then(Value::as_u64)
                .and_then(|l| u32::try_from(l).ok())
                .unwrap_or(0),
            path_pattern: path_pattern(&file),
            file,
            head_sha: head_sha.to_owned(),
        });
    }
    out
}

/// Records findings posted since the last call; returns how many are new.
pub async fn record_posted(store: &Store, run: RunId) -> Result<usize, LearnError> {
    let loaded = store.load_run(run).await?;
    let events = store.events(run).await?;
    let known: Vec<&str> = events
        .iter()
        .filter(|e| e.kind == POSTED_EVENT)
        .filter_map(|e| e.payload["finding"].as_str())
        .collect();
    let head = branch_head(Path::new(&loaded.repo), &loaded).unwrap_or_default();
    let fresh: Vec<Posted> = posted_from(&loaded, &events, &head)
        .into_iter()
        .filter(|p| !known.contains(&p.finding.as_str()))
        .collect();
    for p in &fresh {
        store
            .append_event(
                run,
                Some(StepKind::Learn),
                POSTED_EVENT,
                &serde_json::to_value(p).unwrap_or_default(),
            )
            .await?;
    }
    Ok(fresh.len())
}

/// Lines either side of a finding that still count as "its location".
const NEARBY: u32 = 2;

fn code_changed(repo: &Path, p: &Posted, final_head: &str) -> bool {
    if p.head_sha.is_empty() || final_head.is_empty() || p.head_sha == final_head {
        return false;
    }
    match attestmr_analysis::diff::changed_lines(repo, &p.head_sha, final_head) {
        Ok(c) => {
            c.deleted.contains(&p.file)
                || c.files.get(&p.file).is_some_and(|lines| {
                    lines
                        .range(p.line.saturating_sub(NEARBY)..=p.line + NEARBY)
                        .next()
                        .is_some()
                })
        }
        Err(_) => false,
    }
}

/// Infers verdicts for a run's posted findings and records the ones that
/// changed. Returns the current verdict of every decided finding.
pub async fn sync(
    store: &Store,
    run: RunId,
    reactions: Option<&dyn Reactions>,
) -> Result<Vec<VerdictRecord>, LearnError> {
    record_posted(store, run).await?;
    let loaded = store.load_run(run).await?;
    let events = store.events(run).await?;
    let repo = Path::new(&loaded.repo);
    let final_head = branch_head(repo, &loaded).unwrap_or_default();
    let mr = events
        .iter()
        .rev()
        .find(|e| e.kind == MR_EVENT)
        .and_then(|e| e.payload.pointer("/mr/number").and_then(Value::as_u64));
    let closed = events
        .iter()
        .rev()
        .find(|e| e.kind == CLOSED_EVENT)
        .map(|e| e.payload["merged"] == true);

    let mut decisions: BTreeMap<String, Vec<Decision>> = BTreeMap::new();
    let mut last: BTreeMap<String, VerdictRecord> = BTreeMap::new();
    let mut posted = Vec::new();
    for e in &events {
        let p = &e.payload;
        let who = || p["by"].as_str().unwrap_or("").to_owned();
        match e.kind.as_str() {
            DISMISS_EVENT => decisions
                .entry(p["finding"].as_str().unwrap_or("").to_owned())
                .or_default()
                .push(Decision::Dismiss {
                    by: who(),
                    reason: p["reason"].as_str().unwrap_or("").to_owned(),
                }),
            ACCEPT_EVENT => decisions
                .entry(p["finding"].as_str().unwrap_or("").to_owned())
                .or_default()
                .push(Decision::Accept { by: who() }),
            POSTED_EVENT => posted.extend(serde_json::from_value::<Posted>(p.clone()).ok()),
            VERDICT_EVENT => {
                if let Ok(v) = serde_json::from_value::<VerdictRecord>(p.clone()) {
                    last.insert(v.finding.clone(), v);
                }
            }
            _ => {}
        }
    }

    // A failed lookup leaves the verdict to the other evidence.
    let resolutions: BTreeMap<u64, bool> = match (reactions, mr) {
        (Some(r), Some(mr)) => r
            .resolutions(mr)
            .await
            .unwrap_or_default()
            .into_iter()
            .collect(),
        _ => BTreeMap::new(),
    };
    for p in posted {
        let thumbs = match (reactions, mr) {
            // A reaction lookup that fails leaves the verdict to other evidence.
            (Some(r), Some(mr)) => r.thumbs_down(mr, p.comment_id).await.unwrap_or_default(),
            _ => Vec::new(),
        };
        let signals = Signals {
            decisions: decisions.remove(&p.finding).unwrap_or_default(),
            thumbs_down: thumbs,
            code_changed: code_changed(repo, &p, &final_head),
            resolved: resolutions.get(&p.comment_id).copied(),
            closed,
        };
        let Some((verdict, reason, dismiss_reason)) = infer(&signals) else {
            continue;
        };
        let unchanged = last
            .get(&p.finding)
            .is_some_and(|v| v.verdict == verdict && v.reason == reason);
        if unchanged {
            continue;
        }
        let record = VerdictRecord {
            finding: p.finding.clone(),
            verdict,
            reason,
            dismiss_reason,
            posted: p,
        };
        store
            .append_event(
                run,
                Some(StepKind::Learn),
                VERDICT_EVENT,
                &serde_json::to_value(&record).unwrap_or_default(),
            )
            .await?;
        last.insert(record.finding.clone(), record);
    }
    Ok(last.into_values().collect())
}

/// Latest verdict of every finding on runs of `repo`, with when it was decided.
pub async fn repo_verdicts(
    store: &Store,
    repo: &str,
) -> Result<Vec<(time::OffsetDateTime, VerdictRecord)>, LearnError> {
    let mut out = Vec::new();
    for (id, _, _) in store.list_runs(u32::MAX).await? {
        let run = store.load_run(id).await?;
        if run.repo != repo {
            continue;
        }
        let mut latest: BTreeMap<String, (time::OffsetDateTime, VerdictRecord)> = BTreeMap::new();
        for e in store.events_of_kind(id, VERDICT_EVENT).await? {
            if let Ok(v) = serde_json::from_value::<VerdictRecord>(e.payload) {
                latest.insert(v.finding.clone(), (e.created_at, v));
            }
        }
        out.extend(latest.into_values());
    }
    out.sort_by_key(|(t, _)| *t);
    Ok(out)
}

/// The `learn` pipeline step: snapshots what was posted so later syncs can
/// judge it even if review outputs change.
pub struct LearnStep;

#[async_trait]
impl StepHandler for LearnStep {
    async fn run(&self, ctx: &StepContext) -> Result<StepOutcome, StepError> {
        let n = record_posted(&ctx.store, ctx.run.id)
            .await
            .map_err(|e| StepError::Failed(e.to_string()))?;
        Ok(StepOutcome::Completed(json!({ "posted": n })))
    }
}
