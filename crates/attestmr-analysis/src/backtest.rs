//! Replays the model-free checks on a repository's recent merged changes
//! and compares them with what happened afterwards, so a team sees how
//! AttestMR would have done on its own code before turning it on.
//!
//! "Needed a fix" is decided from history, not guessed: when a later fix or
//! revert changes lines, `git blame` on the version before it names the
//! commits that introduced them.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::LazyLock;

use regex::Regex;
use serde::Serialize;

use crate::cheating::{detect, CheatFinding, DetectOptions, Severity};
use crate::diff::{code_files_at, file_versions, git};

#[derive(Debug, Clone, Serialize)]
pub struct LaterFix {
    pub sha: String,
    pub subject: String,
    pub days_after: i64,
}

#[derive(Debug, Clone, Serialize)]
pub struct ChangeResult {
    pub sha: String,
    pub subject: String,
    pub date: String,
    pub files: usize,
    pub findings: Vec<CheatFinding>,
    /// A finding at or above the blocking severity.
    pub flagged: bool,
    pub needed_fix: Vec<LaterFix>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Backtest {
    pub branch: String,
    pub changes: Vec<ChangeResult>,
    pub flagged: usize,
    pub needed_fix: usize,
    /// Flagged, and later fixed: the checks would have warned in time.
    pub flagged_and_needed_fix: usize,
    /// Flagged, never fixed afterwards: a false alarm, or a problem still there.
    pub flagged_without_fix: usize,
}

static FIX: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(r"(?i)\b(fix(es|ed)?|bug ?fix|hotfix|revert|regression|incident|outage|INC-\d+)\b")
        .ok()
});
static REVERTS: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"This reverts commit ([0-9a-f]{7,40})").ok());
static HUNK: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"^@@ -(\d+)(?:,(\d+))? \+\d+(?:,\d+)? @@").ok());

struct Commit {
    sha: String,
    parent: Option<String>,
    time: i64,
    date: String,
    subject: String,
    body: String,
}

fn commits(repo: &Path, branch: &str, limit: usize) -> Vec<Commit> {
    // Unit separators keep subjects and bodies with tabs or newlines intact.
    let text = git(
        repo,
        &[
            "log",
            "--first-parent",
            &format!("-n{limit}"),
            "--format=%H%x1f%P%x1f%ct%x1f%cI%x1f%s%x1f%b%x1e",
            branch,
        ],
    )
    .unwrap_or_default();
    text.split('\u{1e}')
        .filter_map(|rec| {
            let f: Vec<&str> = rec.trim_start_matches('\n').split('\u{1f}').collect();
            if f.len() < 6 || f[0].is_empty() {
                return None;
            }
            Some(Commit {
                sha: f[0].to_owned(),
                parent: f[1].split_whitespace().next().map(String::from),
                time: f[2].parse().unwrap_or(0),
                date: f[3].to_owned(),
                subject: f[4].to_owned(),
                body: f[5].to_owned(),
            })
        })
        .collect()
}

fn is_code(path: &str) -> bool {
    attestmr_core::languages::language_for_path(path).is_some()
}

/// Commits that introduced the lines `fix` changed, by blame on its parent.
fn blamed(repo: &Path, fix: &Commit) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    let Some(parent) = &fix.parent else {
        return out;
    };
    let diff = git(repo, &["diff", "-U0", "--no-color", parent, &fix.sha]).unwrap_or_default();
    let mut file: Option<String> = None;
    for line in diff.lines() {
        if let Some(f) = line.strip_prefix("--- a/") {
            file = Some(f.to_owned());
        } else if line.starts_with("--- /dev/null") {
            file = None;
        }
        let (Some(f), Some(c)) = (&file, HUNK.as_ref().and_then(|r| r.captures(line))) else {
            continue;
        };
        if !is_code(f) {
            continue;
        }
        let start: u32 = c[1].parse().unwrap_or(0);
        let count: u32 = c.get(2).map_or(1, |m| m.as_str().parse().unwrap_or(1));
        // Pure additions change no existing line; nothing to blame.
        if count == 0 || start == 0 {
            continue;
        }
        let range = format!("{start},{}", start + count - 1);
        let blame = git(
            repo,
            &["blame", "--porcelain", "-L", &range, parent, "--", f],
        )
        .unwrap_or_default();
        for l in blame.lines() {
            if let Some(sha) = l
                .split_whitespace()
                .next()
                .filter(|s| s.len() == 40 && s.chars().all(|c| c.is_ascii_hexdigit()))
            {
                out.insert(sha.to_owned());
            }
        }
    }
    out
}

/// Replays the checks on the last `last` changes of `branch` and looks
/// `window_days` ahead for fixes. Changes are newest first.
pub fn run(
    repo: &Path,
    branch: &str,
    last: usize,
    window_days: i64,
    block_at: Severity,
) -> Backtest {
    // Fixes can come after the newest change looked at, so read more history.
    let history = commits(repo, branch, last * 4 + 200);
    let changes: Vec<&Commit> = history.iter().take(last).collect();
    let in_scope: BTreeSet<&str> = changes.iter().map(|c| c.sha.as_str()).collect();

    let mut fixed_by: BTreeMap<String, Vec<LaterFix>> = BTreeMap::new();
    // History is newest first: a later commit has a smaller index.
    for (fix_pos, fix) in history.iter().enumerate() {
        let text = format!("{}\n{}", fix.subject, fix.body);
        let mut targets: BTreeSet<String> = REVERTS
            .as_ref()
            .map(|r| r.captures_iter(&text).map(|c| c[1].to_owned()).collect())
            .unwrap_or_default();
        if FIX.as_ref().is_some_and(|r| r.is_match(&fix.subject)) {
            targets.extend(blamed(repo, fix));
        }
        for t in targets {
            let Some(change) = changes
                .iter()
                .find(|c| c.sha.starts_with(&t) && c.sha != fix.sha)
            else {
                continue;
            };
            let days = (fix.time - change.time) / 86_400;
            let change_pos = history
                .iter()
                .position(|h| h.sha == change.sha)
                .unwrap_or(0);
            if fix_pos < change_pos && days <= window_days && in_scope.contains(change.sha.as_str())
            {
                fixed_by
                    .entry(change.sha.clone())
                    .or_default()
                    .push(LaterFix {
                        sha: fix.sha.clone(),
                        subject: fix.subject.clone(),
                        days_after: days,
                    });
            }
        }
    }

    let mut results = Vec::new();
    for c in changes {
        let Some(parent) = &c.parent else { continue };
        let files = file_versions(repo, parent, &c.sha).unwrap_or_default();
        let opts = DetectOptions {
            config_changes_required: false,
            severity: Default::default(),
            head_files: code_files_at(repo, &c.sha, 8 << 20).unwrap_or_default(),
        };
        let findings = detect(&files, &opts);
        let flagged = findings.iter().any(|f| f.severity >= block_at);
        results.push(ChangeResult {
            sha: c.sha.clone(),
            subject: c.subject.clone(),
            date: c.date.clone(),
            files: files.len(),
            findings,
            flagged,
            needed_fix: fixed_by.remove(&c.sha).unwrap_or_default(),
        });
    }
    let count = |f: &dyn Fn(&ChangeResult) -> bool| results.iter().filter(|r| f(r)).count();
    Backtest {
        branch: branch.to_owned(),
        flagged: count(&|r| r.flagged),
        needed_fix: count(&|r| !r.needed_fix.is_empty()),
        flagged_and_needed_fix: count(&|r| r.flagged && !r.needed_fix.is_empty()),
        flagged_without_fix: count(&|r| r.flagged && r.needed_fix.is_empty()),
        changes: results,
    }
}
