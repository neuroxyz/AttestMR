//! What happened to a posted finding, inferred from recorded signals.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum Verdict {
    Accepted,
    Dismissed,
    /// No action before the merge request was merged or closed.
    Ignored,
}

/// A finding AttestMR posted on a merge request, with what precision is
/// broken down by.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Posted {
    pub finding: String,
    pub comment_id: u64,
    pub tier: String,
    pub category: String,
    /// FailingTest, ReproScript, Counterexample, ScannerRef or None.
    pub proof_type: String,
    /// reviewer_a or reviewer_b (the first reviewer who raised it).
    pub reviewer: String,
    pub model: String,
    /// Risk route of the change: low, medium, high.
    pub risk_band: String,
    pub file: String,
    pub line: u32,
    /// Directory and extension, e.g. `src/api/*.py`, for grouping by area.
    pub path_pattern: String,
    /// Branch head the finding was posted against.
    pub head_sha: String,
}

/// An explicit human decision, in the order it was recorded.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Decision {
    Accept { by: String },
    Dismiss { by: String, reason: String },
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Signals {
    /// `/attestmr accept` and `/attestmr dismiss`, oldest first.
    pub decisions: Vec<Decision>,
    /// Users who reacted with thumbs-down on the posted comment.
    pub thumbs_down: Vec<String>,
    /// A later commit changed the code at the finding's location.
    pub code_changed: bool,
    /// Some(resolved) when the comment opened a resolvable review thread.
    pub resolved: Option<bool>,
    /// Some(merged) once the merge request is closed or merged.
    pub closed: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VerdictRecord {
    pub finding: String,
    pub verdict: Verdict,
    pub reason: String,
    /// Free-text reason a human gave when dismissing, for conventions.
    #[serde(default)]
    pub dismiss_reason: Option<String>,
    pub posted: Posted,
}

/// Explicit decisions beat reactions, reactions beat inferred code changes,
/// and only an undecided finding on a closed merge request is IGNORED.
/// Returns None while the outcome is still open.
pub fn infer(s: &Signals) -> Option<(Verdict, String, Option<String>)> {
    if let Some(last) = s.decisions.last() {
        return Some(match last {
            Decision::Accept { by } => (Verdict::Accepted, format!("accepted by {by}"), None),
            Decision::Dismiss { by, reason } => (
                Verdict::Dismissed,
                format!("dismissed by {by}"),
                Some(reason.clone()),
            ),
        });
    }
    if let Some(user) = s.thumbs_down.first() {
        return Some((Verdict::Dismissed, format!("thumbs-down by {user}"), None));
    }
    // Resolving a thread is a person's call; whether the code moved says which way.
    if s.resolved == Some(true) {
        return Some(if s.code_changed {
            (
                Verdict::Accepted,
                "thread resolved after a change".into(),
                None,
            )
        } else {
            (
                Verdict::Dismissed,
                "thread resolved without a change".into(),
                None,
            )
        });
    }
    if s.code_changed {
        return Some((
            Verdict::Accepted,
            "code at the location changed in a later commit".into(),
            None,
        ));
    }
    s.closed.map(|merged| {
        (
            Verdict::Ignored,
            format!(
                "no action before the merge request was {}",
                if merged { "merged" } else { "closed" }
            ),
            None,
        )
    })
}

/// `src/api/users.py` -> `src/api/*.py`; files without an extension keep their name.
pub fn path_pattern(path: &str) -> String {
    let (dir, name) = path.rsplit_once('/').unwrap_or(("", path));
    let pattern = match name.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() => format!("*.{ext}"),
        _ => name.to_owned(),
    };
    if dir.is_empty() {
        pattern
    } else {
        format!("{dir}/{pattern}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn order_of_evidence() {
        let mut s = Signals::default();
        assert_eq!(infer(&s), None, "open until something happens");
        s.closed = Some(true);
        assert_eq!(infer(&s).map(|v| v.0), Some(Verdict::Ignored));
        s.code_changed = true;
        assert_eq!(infer(&s).map(|v| v.0), Some(Verdict::Accepted));
        s.resolved = Some(true);
        assert_eq!(
            infer(&s).map(|v| (v.0, v.1)),
            Some((Verdict::Accepted, "thread resolved after a change".into()))
        );
        s.code_changed = false;
        assert_eq!(
            infer(&s).map(|v| (v.0, v.1)),
            Some((
                Verdict::Dismissed,
                "thread resolved without a change".into()
            ))
        );
        s.code_changed = true;
        s.resolved = Some(false);
        assert_eq!(
            infer(&s).map(|v| v.0),
            Some(Verdict::Accepted),
            "an open thread leaves it to the code"
        );
        s.thumbs_down = vec!["bob".into()];
        assert_eq!(infer(&s).map(|v| v.0), Some(Verdict::Dismissed));
        s.decisions = vec![
            Decision::Dismiss {
                by: "bob".into(),
                reason: "style".into(),
            },
            Decision::Accept { by: "alice".into() },
        ];
        assert_eq!(
            infer(&s).map(|v| v.0),
            Some(Verdict::Accepted),
            "the latest decision wins"
        );
    }

    #[test]
    fn patterns() {
        assert_eq!(path_pattern("src/api/users.py"), "src/api/*.py");
        assert_eq!(path_pattern("Makefile"), "Makefile");
        assert_eq!(path_pattern("a/.env"), "a/.env");
    }
}
