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

/// The diff in chunks of at most about `max` characters, each holding whole
/// files of one component or top-level folder where it can, so a large merge
/// request is reviewed in parts that each fit the model's attention.
pub fn chunks(diff: &str, max: usize, group_of: &dyn Fn(&str) -> String) -> Vec<String> {
    if diff.len() <= max {
        return vec![diff.to_owned()];
    }
    let mut groups: std::collections::BTreeMap<String, Vec<String>> = Default::default();
    for (file, section) in split_diff(diff) {
        groups.entry(group_of(&file)).or_default().push(section);
    }
    let mut out: Vec<String> = Vec::new();
    let mut cur = String::new();
    for (_, sections) in groups {
        let total: usize = sections.iter().map(String::len).sum();
        // A group that fits starts a new chunk when the current one is full;
        // a group too large on its own is split by file.
        if !cur.is_empty() && cur.len() + total > max {
            out.push(std::mem::take(&mut cur));
        }
        for sec in sections {
            if !cur.is_empty() && cur.len() + sec.len() > max {
                out.push(std::mem::take(&mut cur));
            }
            cur.push_str(&sec);
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

/// Renumbers newly found findings past the ids of findings carried over
/// from an earlier review, keeping the carried ones as they were.
pub fn renumber_new(new: &mut [TieredFinding], carried: &[TieredFinding]) {
    if carried.iter().any(|c| new.iter().any(|n| n.id == c.id)) {
        let snapshot: Vec<TieredFinding> = carried.to_vec();
        renumber(new, &snapshot);
    }
}

/// Renumbers findings so ids stay unique next to `existing`.
pub fn renumber(findings: &mut [TieredFinding], existing: &[TieredFinding]) {
    let mut next = existing
        .iter()
        .filter_map(|t| t.id.strip_prefix('R').and_then(|n| n.parse::<usize>().ok()))
        .max()
        .unwrap_or(0);
    for f in findings {
        next += 1;
        f.id = format!("R{next}");
    }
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

    #[test]
    fn large_diffs_split_by_folder() {
        let section = |f: &str, n: usize| format!("diff --git a/{f} b/{f}\n{}", "+x\n".repeat(n));
        let diff = [
            section("api/a.go", 30),
            section("api/b.go", 30),
            section("web/c.ts", 30),
            section("web/d.ts", 30),
        ]
        .concat();
        let top = |f: &str| f.split('/').next().unwrap_or("").to_owned();
        let parts = chunks(&diff, 250, &top);
        assert_eq!(parts.len(), 2, "{parts:?}");
        assert!(
            parts[0].contains("api/a.go")
                && parts[0].contains("api/b.go")
                && !parts[0].contains("web/")
        );
        assert_eq!(chunks(&diff, 1_000_000, &top).len(), 1);
        let mut new = vec![finding("x.py"), finding("y.py")];
        renumber(&mut new, &[finding("z.py")]);
        assert_eq!(
            new.iter().map(|f| f.id.as_str()).collect::<Vec<_>>(),
            ["R1", "R2"],
            "F-z.py is not an R id"
        );
    }
}
