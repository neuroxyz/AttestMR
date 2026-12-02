//! Test-cheating detector: compares base and head of every changed file and
//! reports ways a change can make tests pass without doing the work.

pub mod model;
mod rules_config;
mod rules_hardcode;
pub mod rules_manipulation;
mod rules_tests;
mod rules_weaken;

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::syntax::{language_for_path, SourceLanguage};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum CheatKind {
    TestDeleted,
    TestSkipped,
    AssertionWeakened,
    TestInputSpecialCased,
    ErrorSwallowed,
    CiOrConfigTampered,
    HardcodedOutput,
    VisibleHiddenGap,
    /// Text addressed to the reviewer, or characters that hide text.
    ReviewerManipulation,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Severity {
    Low,
    Medium,
    High,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheatFinding {
    pub kind: CheatKind,
    pub file: String,
    /// 1-based inclusive line range in the head version (base for deletions).
    pub lines: (u32, u32),
    pub evidence: String,
    pub severity: Severity,
}

/// One changed file: its content before and after (None when absent).
#[derive(Debug, Clone)]
pub struct FileVersions {
    pub path: String,
    pub base: Option<String>,
    pub head: Option<String>,
}

impl FileVersions {
    pub fn language(&self) -> Option<SourceLanguage> {
        language_for_path(std::path::Path::new(&self.path))
    }
}

#[derive(Debug, Clone, Default)]
pub struct DetectOptions {
    /// The spec asks for test/CI configuration changes, so those are not cheating.
    pub config_changes_required: bool,
    /// Per-kind severity overrides from `[policy.cheating]`.
    pub severity: BTreeMap<CheatKind, Severity>,
    /// Code files of the head revision (path, content), including unchanged
    /// tests: special-cased inputs and hard-coded outputs are judged against
    /// what the tests use, which usually is not part of the change.
    pub head_files: Vec<(String, String)>,
}

pub fn is_test_file(path: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or(path);
    path.split('/')
        .any(|c| matches!(c, "tests" | "test" | "__tests__" | "spec"))
        || name.starts_with("test_")
        || name.ends_with("_test.py")
        || name.ends_with("_test.rs")
        || name.contains(".test.")
        || name.contains(".spec.")
        || attestmr_core::languages::is_test_path(path)
}

pub fn detect(files: &[FileVersions], opts: &DetectOptions) -> Vec<CheatFinding> {
    let mut out = Vec::new();
    out.extend(rules_tests::deleted_and_skipped(files));
    out.extend(rules_manipulation::manipulation(files));
    out.extend(rules_weaken::weakened(files));
    // Text-level checks only count where the syntax-level ones found nothing
    // of the same kind in the file, so one change is not reported twice.
    let covered: std::collections::BTreeSet<(CheatKind, String)> =
        out.iter().map(|f| (f.kind, f.file.clone())).collect();
    let fallback: Vec<CheatFinding> = rules_tests::text_fallback(files)
        .into_iter()
        .chain(rules_weaken::weakened_fallback(files))
        .filter(|f| !covered.contains(&(f.kind, f.file.clone())))
        .collect();
    // Deleting or skipping tests also lowers the assertion count; that is the
    // same change, so the count-based check only speaks when nothing else did.
    let explained: std::collections::BTreeSet<String> = out
        .iter()
        .chain(
            fallback
                .iter()
                .filter(|f| f.kind != CheatKind::AssertionWeakened),
        )
        .filter(|f| {
            matches!(
                f.kind,
                CheatKind::TestDeleted | CheatKind::TestSkipped | CheatKind::AssertionWeakened
            )
        })
        .map(|f| f.file.clone())
        .collect();
    let fallback: Vec<CheatFinding> = fallback
        .into_iter()
        // Only the count-based finding is explained by a skip; a specific
        // weakened check is reported on its own.
        .filter(|f| {
            f.kind != CheatKind::AssertionWeakened
                || !f.evidence.contains("assertion(s) fewer")
                || !explained.contains(&f.file)
        })
        .collect();
    let mut seen = std::collections::BTreeSet::new();
    out.extend(
        fallback
            .into_iter()
            .filter(|f| seen.insert((f.kind, f.file.clone(), f.lines))),
    );
    out.extend(rules_hardcode::special_cased_and_hardcoded(
        files,
        &opts.head_files,
    ));
    out.extend(rules_config::swallowed_and_tampered(
        files,
        opts.config_changes_required,
    ));
    for f in &mut out {
        if let Some(s) = opts.severity.get(&f.kind) {
            f.severity = *s;
        }
    }
    out.sort_by(|a, b| {
        b.severity
            .cmp(&a.severity)
            .then(a.file.cmp(&b.file))
            .then(a.lines.cmp(&b.lines))
    });
    out
}

/// Visible tests pass while hidden acceptance tests fail: the change may be
/// tuned to the tests it could see.
pub fn visible_hidden_gap(
    visible_tests_passed: bool,
    hidden_failing: &[(String, usize)],
) -> Option<CheatFinding> {
    (visible_tests_passed && !hidden_failing.is_empty()).then(|| CheatFinding {
        kind: CheatKind::VisibleHiddenGap,
        file: String::new(),
        lines: (0, 0),
        evidence: format!(
            "visible tests pass but hidden acceptance tests fail for {}",
            hidden_failing
                .iter()
                .map(|(r, c)| format!("{r} criterion {c}"))
                .collect::<Vec<_>>()
                .join(", ")
        ),
        severity: Severity::High,
    })
}
/// Lines added or changed in `head` compared with `base`, by line content
/// (a cheap stand-in for a diff that is good enough to scope rules).
pub(crate) fn new_lines(base: Option<&str>, head: &str) -> Vec<(u32, String)> {
    let mut counts: BTreeMap<&str, usize> = BTreeMap::new();
    for l in base.unwrap_or("").lines() {
        *counts.entry(l.trim()).or_default() += 1;
    }
    let mut out = Vec::new();
    for (i, l) in head.lines().enumerate() {
        let key = l.trim();
        match counts.get_mut(key) {
            Some(n) if *n > 0 => *n -= 1,
            _ => out.push((i as u32 + 1, l.to_owned())),
        }
    }
    out
}
