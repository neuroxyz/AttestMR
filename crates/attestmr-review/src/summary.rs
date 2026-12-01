//! Behaviour summary for the merge request: what changes for users, what
//! changed without being requested, and what was not delivered.
//!
//! The model only describes the diff. Its claims are checked against the spec
//! and the diff before they reach the report, and "not delivered" is computed
//! from hidden-test results, never taken from the model.

use std::collections::{BTreeMap, BTreeSet};

use attestmr_core::Role;
use attestmr_llm::{
    complete_structured, untrusted_block, CompletionRequest, LlmError, LlmProvider, DATA_POLICY,
};
use attestmr_spec::Spec;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Change {
    /// One plain-language sentence a user of the software would understand.
    pub text_en: String,
    /// Bangla version, when the summary is bilingual.
    #[serde(default)]
    pub text_bn: Option<String>,
    /// REQ ids this change delivers.
    pub requirements: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Unrequested {
    pub text_en: String,
    #[serde(default)]
    pub text_bn: Option<String>,
    /// File in the diff that makes the change.
    pub file: String,
    /// Line in the new version of the file.
    pub line: u32,
    /// Why a human should look: scope creep, hidden behaviour, possible backdoor.
    pub concern: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
struct SummaryOutput {
    changes: Vec<Change>,
    not_requested: Vec<Unrequested>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Undelivered {
    pub requirement: String,
    pub title: String,
    /// "hidden tests failing" or "no hidden test covers it".
    pub reason: String,
    /// Acceptance criteria (1-based) that failed or had no test.
    pub criteria: Vec<usize>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BehaviourSummary {
    pub bilingual: bool,
    pub changes: Vec<Change>,
    pub not_requested: Vec<Unrequested>,
    pub not_delivered: Vec<Undelivered>,
}

/// Hidden-test status per acceptance criterion: (REQ id, criterion index) pairs.
#[derive(Debug, Clone, Default)]
pub struct Delivery {
    pub failing: Vec<(String, usize)>,
    pub unverified: Vec<(String, usize)>,
}

const SYSTEM: &str = "You describe a code change for the people who requested it. \
Compare the diff with the approved spec. \
List under `changes` each new or changed behaviour a user would notice, in one plain sentence without jargon, with the REQ ids it delivers. \
List under `not_requested` every behaviour change in the diff that no requirement asks for: extra features, changed defaults, new network calls, \
new credentials or users, disabled checks, logging of personal data, anything that could be a backdoor. Give the file and new-file line, and say why a human should look. \
Refactors with no behaviour change belong in neither list. Do not judge whether requirements are met; tests decide that.";

/// Files and new-side line ranges touched by a unified diff.
fn diff_files(diff: &str) -> BTreeMap<String, Vec<(u32, u32)>> {
    let mut out: BTreeMap<String, Vec<(u32, u32)>> = BTreeMap::new();
    let mut current: Option<String> = None;
    for line in diff.lines() {
        if let Some(path) = line.strip_prefix("+++ ") {
            current = path
                .strip_prefix("b/")
                .map(String::from)
                .filter(|_| path != "/dev/null");
        } else if let (Some(file), Some(hunk)) = (&current, line.strip_prefix("@@ ")) {
            let new = hunk.split(' ').find(|p| p.starts_with('+')).unwrap_or("+0");
            let mut parts = new.trim_start_matches('+').split(',');
            let start: u32 = parts.next().and_then(|s| s.parse().ok()).unwrap_or(0);
            let len: u32 = parts.next().and_then(|s| s.parse().ok()).unwrap_or(1);
            out.entry(file.clone())
                .or_default()
                .push((start, start + len.max(1) - 1));
        }
    }
    out
}

/// Requirements whose hidden tests fail or that no hidden test covers.
pub fn not_delivered(spec: &Spec, delivery: &Delivery) -> Vec<Undelivered> {
    let mut out = Vec::new();
    for req in &spec.requirements {
        let failing: Vec<usize> = delivery
            .failing
            .iter()
            .filter(|(r, _)| *r == req.id)
            .map(|(_, c)| *c)
            .collect();
        let unverified: Vec<usize> = delivery
            .unverified
            .iter()
            .filter(|(r, _)| *r == req.id)
            .map(|(_, c)| *c)
            .collect();
        let (reason, criteria) = if !failing.is_empty() {
            ("hidden tests failing", failing)
        } else if !unverified.is_empty() {
            ("no hidden test covers it", unverified)
        } else {
            continue;
        };
        out.push(Undelivered {
            requirement: req.id.clone(),
            title: req.title_en.clone(),
            reason: reason.into(),
            criteria,
        });
    }
    out
}

/// Asks the summary model about the diff, then keeps only claims that hold up:
/// REQ ids must exist, locations must be in the diff. A "change" that cites no
/// real requirement is moved to "not requested", since nothing asked for it.
pub async fn summarize(
    provider: &dyn LlmProvider,
    spec: &Spec,
    diff: &str,
    bilingual: bool,
    delivery: &Delivery,
) -> Result<BehaviourSummary, LlmError> {
    let reqs: Vec<serde_json::Value> = spec
        .requirements
        .iter()
        .map(|r| serde_json::json!({ "id": r.id, "title": r.title_en, "statement": r.statement, "acceptance_criteria": r.acceptance_criteria }))
        .collect();
    let language = if bilingual {
        "Write `text_en` in English and `text_bn` in Bangla for every item."
    } else {
        "Write `text_en` in English and leave `text_bn` null."
    };
    let user = format!(
        "{language}\n\nApproved spec:\n{}\nNon-goals:\n{}\nDiff:\n{}",
        untrusted_block(
            "spec requirements",
            &serde_json::to_string_pretty(&reqs).unwrap_or_default()
        ),
        untrusted_block("spec non-goals", &spec.non_goals.join("\n")),
        untrusted_block("diff", diff),
    );
    let out = complete_structured::<SummaryOutput>(
        provider,
        CompletionRequest::new(Role::Summary)
            .system(format!("{SYSTEM}\n\n{DATA_POLICY}"))
            .user(user),
    )
    .await?
    .value;

    let known: BTreeSet<&str> = spec.requirements.iter().map(|r| r.id.as_str()).collect();
    let files = diff_files(diff);
    let first_line = |file: &str| files.get(file).and_then(|r| r.first()).map(|r| r.0);
    let (mut changes, mut not_requested) = (Vec::new(), Vec::new());
    for mut c in out.changes {
        c.requirements.retain(|r| known.contains(r.as_str()));
        if !bilingual {
            c.text_bn = None;
        }
        if c.requirements.is_empty() {
            // Point at the first changed file; the reviewer of the report follows the link.
            if let Some((file, ranges)) = files.iter().next() {
                not_requested.push(Unrequested {
                    text_en: c.text_en,
                    text_bn: c.text_bn,
                    file: file.clone(),
                    line: ranges.first().map(|r| r.0).unwrap_or(1),
                    concern: "described as a change but maps to no requirement".into(),
                });
            }
        } else {
            changes.push(c);
        }
    }
    for mut u in out.not_requested {
        if !bilingual {
            u.text_bn = None;
        }
        let Some(ranges) = files.get(&u.file) else {
            // A location outside the diff can't be linked or checked; keep the
            // concern but anchor it to a real change rather than drop it.
            if let Some((file, r)) = files.iter().next() {
                u.concern = format!("{} (model cited {}, not in the diff)", u.concern, u.file);
                u.file = file.clone();
                u.line = r.first().map(|x| x.0).unwrap_or(1);
                not_requested.push(u);
            }
            continue;
        };
        if !ranges.iter().any(|(a, b)| (*a..=*b).contains(&u.line)) {
            u.line = first_line(&u.file).unwrap_or(1);
        }
        not_requested.push(u);
    }
    Ok(BehaviourSummary {
        bilingual,
        changes,
        not_requested,
        not_delivered: not_delivered(spec, delivery),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn diff_ranges_follow_hunk_headers() {
        let d = "--- a/src/a.py\n+++ b/src/a.py\n@@ -1,3 +10,4 @@ def f\n x\n+y\n--- /dev/null\n+++ b/src/new.py\n@@ -0,0 +1 @@\n+z\n--- a/gone.py\n+++ /dev/null\n@@ -1 +0,0 @@\n-x\n";
        let f = diff_files(d);
        assert_eq!(f["src/a.py"], vec![(10, 13)]);
        assert_eq!(f["src/new.py"], vec![(1, 1)]);
        assert!(!f.contains_key("gone.py"));
    }
}
