//! What changed between two versions of a spec, by requirement id. Ids are
//! assigned by source position, so an edited document keeps the ids of the
//! requirements it did not move.

use serde::{Deserialize, Serialize};

use crate::{Requirement, Spec};

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpecDiff {
    pub added: Vec<String>,
    pub removed: Vec<String>,
    /// (id, what changed: title, statement, criteria, priority).
    pub changed: Vec<(String, Vec<String>)>,
    pub unchanged: Vec<String>,
}

impl SpecDiff {
    pub fn is_empty(&self) -> bool {
        self.added.is_empty() && self.removed.is_empty() && self.changed.is_empty()
    }

    /// Requirements whose acceptance tests can be reused as they are.
    pub fn reusable(&self) -> &[String] {
        &self.unchanged
    }
}

fn differences(a: &Requirement, b: &Requirement) -> Vec<String> {
    let mut out = Vec::new();
    if a.title_en != b.title_en {
        out.push("title".into());
    }
    if a.statement != b.statement {
        out.push("statement".into());
    }
    if a.acceptance_criteria != b.acceptance_criteria {
        out.push("acceptance criteria".into());
    }
    if a.priority != b.priority {
        out.push("priority".into());
    }
    out
}

pub fn diff(old: &Spec, new: &Spec) -> SpecDiff {
    let mut d = SpecDiff::default();
    for n in &new.requirements {
        match old.requirements.iter().find(|o| o.id == n.id) {
            None => d.added.push(n.id.clone()),
            Some(o) => {
                let what = differences(o, n);
                if what.is_empty() {
                    d.unchanged.push(n.id.clone());
                } else {
                    d.changed.push((n.id.clone(), what));
                }
            }
        }
    }
    d.removed = old
        .requirements
        .iter()
        .filter(|o| !new.requirements.iter().any(|n| n.id == o.id))
        .map(|o| o.id.clone())
        .collect();
    d
}

/// SPEC_DIFF.md for the approver.
pub fn render(d: &SpecDiff, old: &Spec, new: &Spec, parent_run: &str) -> String {
    let title = |s: &Spec, id: &str| {
        s.requirements
            .iter()
            .find(|r| r.id == id)
            .map(|r| r.title_en.clone())
            .unwrap_or_default()
    };
    let mut md = format!("# Changes since run {parent_run}\n\n");
    if d.is_empty() {
        md.push_str("No requirement changed.\n");
    }
    let section = |md: &mut String, head: &str, items: Vec<String>| {
        if !items.is_empty() {
            md.push_str(&format!("## {head}\n\n"));
            for i in items {
                md.push_str(&format!("- {i}\n"));
            }
            md.push('\n');
        }
    };
    section(
        &mut md,
        "Added",
        d.added
            .iter()
            .map(|id| format!("{id} {}", title(new, id)))
            .collect(),
    );
    section(
        &mut md,
        "Changed",
        d.changed
            .iter()
            .map(|(id, what)| format!("{id} {} ({})", title(new, id), what.join(", ")))
            .collect(),
    );
    section(
        &mut md,
        "Removed",
        d.removed
            .iter()
            .map(|id| format!("{id} {}", title(old, id)))
            .collect(),
    );
    if !d.unchanged.is_empty() {
        md.push_str(&format!(
            "Unchanged: {}. Their hidden acceptance tests are reused; only the requirements above get new ones.\n",
            d.unchanged.join(", ")
        ));
    }
    md
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    fn spec(reqs: &[(&str, &str, &str)]) -> Spec {
        let requirements: Vec<serde_json::Value> = reqs
            .iter()
            .map(|(id, title, then)| serde_json::json!({"id": id, "title_en": title, "title_bn": null, "statement": title, "acceptance_criteria": [{"given": "g", "when": "w", "then": then}], "priority": "must", "source_refs": [], "source_language": "en", "open_questions": []}))
            .collect();
        serde_json::from_value(serde_json::json!({"schema_version": crate::spec::SCHEMA_VERSION, "run_id": "r", "bilingual": false, "sources": [], "requirements": requirements,
            "contract": crate::InterfaceContract::default(), "non_goals": [], "contradictions": [], "flags": [], "quarantined": [], "notes": []}))
        .unwrap()
    }

    #[test]
    fn requirements_are_compared_by_id() {
        let old = spec(&[
            ("REQ-001", "Export", "csv"),
            ("REQ-002", "Email", "sent"),
            ("REQ-003", "Audit", "logged"),
        ]);
        let new = spec(&[
            ("REQ-001", "Export", "csv"),
            ("REQ-002", "Email", "sent within 5 minutes"),
            ("REQ-004", "Import", "parsed"),
        ]);
        let d = diff(&old, &new);
        assert_eq!(d.unchanged, vec!["REQ-001"]);
        assert_eq!(
            d.changed,
            vec![("REQ-002".to_owned(), vec!["acceptance criteria".to_owned()])]
        );
        assert_eq!(d.added, vec!["REQ-004"]);
        assert_eq!(d.removed, vec!["REQ-003"]);
        let md = render(&d, &old, &new, "run-1");
        assert!(
            md.contains("REQ-002 Email (acceptance criteria)") && md.contains("Unchanged: REQ-001")
        );
    }
}
