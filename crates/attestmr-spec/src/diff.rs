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

/// Code and tests a changed requirement touches, found through the
/// interface contract: its functions and HTTP routes, and the tests that
/// mention them or the requirement id.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Affected {
    pub requirement: String,
    /// "file:line  what" for each place the contract's names appear.
    pub code: Vec<String>,
    pub tests: Vec<String>,
}

fn needles(spec: &Spec, req: &str) -> Vec<String> {
    let mut out = Vec::new();
    for item in &spec.contract.items {
        match item {
            crate::ContractItem::Function {
                name, requirements, ..
            } if requirements.iter().any(|r| r == req) => {
                out.push(name.rsplit('.').next().unwrap_or(name).to_owned());
            }
            crate::ContractItem::HttpEndpoint {
                path, requirements, ..
            } if requirements.iter().any(|r| r == req) => {
                // The route's fixed part, which appears in route tables.
                let fixed: String = path
                    .split('{')
                    .next()
                    .unwrap_or(path)
                    .split(':')
                    .next()
                    .unwrap_or(path)
                    .trim_end_matches('/')
                    .to_owned();
                if fixed.len() > 1 {
                    out.push(fixed);
                }
            }
            crate::ContractItem::CliCommand {
                command,
                requirements,
                ..
            } if requirements.iter().any(|r| r == req) => {
                if let Some(word) = command.split_whitespace().nth(1) {
                    out.push(word.to_owned());
                }
            }
            _ => {}
        }
    }
    out
}

fn is_test(path: &str) -> bool {
    let p = path.to_ascii_lowercase();
    p.contains("/test")
        || p.starts_with("test")
        || p.contains("spec/")
        || p.contains("_test.")
        || p.contains(".test.")
        || p.contains(".spec.")
        || p.contains("tests/")
}

/// For every changed or removed requirement, the code and tests in `repo`
/// that the old spec's contract ties to it.
pub fn affected(d: &SpecDiff, old: &Spec, repo: &std::path::Path) -> Vec<Affected> {
    let ids: Vec<String> = d
        .changed
        .iter()
        .map(|(id, _)| id.clone())
        .chain(d.removed.iter().cloned())
        .collect();
    if ids.is_empty() {
        return Vec::new();
    }
    let mut files: Vec<(String, String)> = Vec::new();
    for e in ignore::WalkBuilder::new(repo)
        .hidden(true)
        .build()
        .flatten()
    {
        if !e.file_type().is_some_and(|t| t.is_file()) || files.len() > 20_000 {
            continue;
        }
        let Ok(rel) = e.path().strip_prefix(repo) else {
            continue;
        };
        let rel = rel.to_string_lossy().replace('\\', "/");
        if let Ok(text) = std::fs::read_to_string(e.path()) {
            if text.len() < 1_000_000 {
                files.push((rel, text));
            }
        }
    }
    ids.into_iter()
        .map(|req| {
            let names = needles(old, &req);
            let mut code = Vec::new();
            let mut tests = std::collections::BTreeSet::new();
            for (path, text) in &files {
                let test = is_test(path);
                for (n, line) in text.lines().enumerate() {
                    let hit = names.iter().find(|w| line.contains(w.as_str()));
                    if test && (hit.is_some() || line.contains(&req)) {
                        tests.insert(path.clone());
                    } else if let Some(w) = hit {
                        // Definitions and routes, not every call.
                        let t = line.trim_start();
                        let defines = [
                            "def ",
                            "fn ",
                            "func ",
                            "function ",
                            "export ",
                            "public ",
                            "@app.",
                            "@router.",
                            "router.",
                            "app.",
                            "Route::",
                            "@GetMapping",
                            "@PostMapping",
                            "@RequestMapping",
                            "path(",
                        ]
                        .iter()
                        .any(|k| t.starts_with(k) || t.contains(k));
                        if defines && code.len() < 30 {
                            code.push(format!("{path}:{}  `{w}`", n + 1));
                        }
                    }
                }
            }
            Affected {
                requirement: req,
                code,
                tests: tests.into_iter().collect(),
            }
        })
        .collect()
}

/// The "Affected code and tests" section of SPEC_DIFF.md.
pub fn render_affected(items: &[Affected]) -> String {
    if items.is_empty() {
        return String::new();
    }
    let mut md = String::from("\n## Affected code and tests\n\nFound through the old spec's interface contract. The follow-up run works from this list.\n\n");
    for a in items {
        md.push_str(&format!("### {}\n\n", a.requirement));
        if a.code.is_empty() && a.tests.is_empty() {
            md.push_str("Nothing in the contract points at code for this requirement.\n\n");
            continue;
        }
        for c in &a.code {
            md.push_str(&format!("- code: {c}\n"));
        }
        for t in &a.tests {
            md.push_str(&format!("- tests: {t}\n"));
        }
        md.push('\n');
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

    #[test]
    fn changed_requirements_point_at_their_code_and_tests() {
        let mut old = spec(&[("REQ-001", "Export", "csv"), ("REQ-002", "Email", "sent")]);
        old.contract = serde_json::from_value(serde_json::json!({"items": [
            {"kind": "function", "module": "shop.export", "name": "export_orders", "signature": "def export_orders()", "params": [], "returns": "str", "description": "d", "requirements": ["REQ-001"]},
            {"kind": "http_endpoint", "method": "POST", "path": "/emails/{id}", "responses": [], "description": "d", "requirements": ["REQ-002"]}
        ]})).unwrap();
        let new = spec(&[
            ("REQ-001", "Export", "csv with header"),
            ("REQ-002", "Email", "sent"),
        ]);
        let repo = tempfile::tempdir().unwrap();
        let w = |p: &str, t: &str| {
            let path = repo.path().join(p);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, t).unwrap();
        };
        w("shop/export.py", "def export_orders():\n    return ''\n");
        w(
            "shop/api.py",
            "@app.post('/emails/<id>')\ndef send(id):\n    pass\n",
        );
        w(
            "tests/test_export.py",
            "from shop.export import export_orders\n",
        );
        let a = affected(&diff(&old, &new), &old, repo.path());
        assert_eq!(a.len(), 1, "only REQ-001 changed");
        assert_eq!(a[0].code, vec!["shop/export.py:1  `export_orders`"]);
        assert_eq!(a[0].tests, vec!["tests/test_export.py"]);
        assert!(render_affected(&a).contains("### REQ-001"));
    }
}
