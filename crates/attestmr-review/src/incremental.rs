//! Re-review after a push: only files whose change differs from the last
//! review of the same merge request go to the reviewers again. Findings on
//! untouched files carry over with their proofs, which were verified on
//! exactly that code. A file's change is identified by its section of the
//! diff against the base, so a push that touches one file leaves the
//! others' hashes as they were.

use std::collections::{BTreeMap, BTreeSet};

use sha2::{Digest, Sha256};

use crate::debate::TieredFinding;

/// The diff split into (file, section), in order.
pub fn split_diff(diff: &str) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    for line in diff.split_inclusive('\n') {
        if let Some(rest) = line.strip_prefix("diff --git a/") {
            // "a/x b/x": without renames both names are the same.
            let name = rest
                .trim_end()
                .rsplit_once(" b/")
                .map(|(a, _)| a)
                .unwrap_or(rest.trim_end());
            out.push((name.to_owned(), String::new()));
        }
        if let Some((_, s)) = out.last_mut() {
            s.push_str(line);
        }
    }
    out
}

/// A hash per changed file; the spec is part of it, since a changed spec
/// changes what counts as a bug.
pub fn hashes(diff: &str, spec_hash: &str) -> BTreeMap<String, String> {
    split_diff(diff)
        .into_iter()
        .map(|(f, s)| {
            let mut h = Sha256::new();
            h.update(spec_hash.as_bytes());
            h.update([0u8]);
            h.update(s.as_bytes());
            (f, hex::encode(h.finalize()))
        })
        .collect()
}

fn files_of(t: &TieredFinding) -> BTreeSet<String> {
    let v = serde_json::to_value(t).unwrap_or_default();
    v["members"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|m| m["finding"]["location"]["file"].as_str().map(String::from))
        .collect()
}

#[derive(Debug, Clone, PartialEq)]
pub struct Plan {
    /// Earlier findings whose files are unchanged.
    pub reused: Vec<TieredFinding>,
    /// Files to review again.
    pub review: BTreeSet<String>,
}

pub fn plan(
    prior_hashes: &BTreeMap<String, String>,
    prior_findings: &[TieredFinding],
    current: &BTreeMap<String, String>,
) -> Plan {
    let same = |f: &String| {
        prior_hashes
            .get(f)
            .is_some_and(|h| current.get(f) == Some(h))
    };
    let review: BTreeSet<String> = current.keys().filter(|f| !same(f)).cloned().collect();
    let reused = prior_findings
        .iter()
        .filter(|t| {
            let files = files_of(t);
            !files.is_empty() && files.iter().all(same)
        })
        .cloned()
        .collect();
    Plan { reused, review }
}

/// The diff restricted to `files`.
pub fn only(diff: &str, files: &BTreeSet<String>) -> String {
    split_diff(diff)
        .into_iter()
        .filter(|(f, _)| files.contains(f))
        .map(|(_, s)| s)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const DIFF: &str = "diff --git a/a.py b/a.py\n--- a/a.py\n+++ b/a.py\n@@ -1 +1 @@\n-x\n+y\ndiff --git a/b.py b/b.py\n--- a/b.py\n+++ b/b.py\n@@ -1 +1 @@\n-p\n+q\n";

    fn finding(file: &str) -> TieredFinding {
        serde_json::from_value(serde_json::json!({
            "id": format!("F-{file}"), "tier": "PROVEN", "category": "correctness",
            "members": [{"reviewer": "reviewer_a", "verdict": {"verdict": "not_reproduced"}, "finding": {
                "id": "x", "category": "correctness", "location": {"file": file, "start_line": 1, "end_line": 1},
                "claim": "c", "expected_behaviour": "e", "proof": {"type": "None"}}}],
            "proof": null, "regression": false, "dispute": null, "blocking": true
        }))
        .unwrap()
    }

    #[test]
    fn only_changed_files_are_reviewed_again() {
        let before = hashes(DIFF, "s1");
        let pushed = DIFF.replace("+q", "+r");
        let after = hashes(&pushed, "s1");
        let p = plan(&before, &[finding("a.py"), finding("b.py")], &after);
        assert_eq!(p.review, ["b.py".to_owned()].into());
        assert_eq!(p.reused.len(), 1);
        assert_eq!(p.reused[0].id, "F-a.py");
        assert!(only(&pushed, &p.review).starts_with("diff --git a/b.py"));
        assert!(!only(&pushed, &p.review).contains("a.py"));
        // A new spec means everything is reviewed again.
        let respec = plan(&before, &[finding("a.py")], &hashes(DIFF, "s2"));
        assert_eq!(respec.review.len(), 2);
        assert!(respec.reused.is_empty());
    }
}
