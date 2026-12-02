//! The team's own rules (`[[policy.rules]]`), evaluated on a run's results.

use attestmr_core::config::PolicyRule;
use serde::Serialize;
use serde_json::Value;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RuleState {
    /// The rule does not apply to this change.
    NotApplicable,
    Passed,
    /// Waiting for something people do later, such as approvals.
    Pending,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RuleOutcome {
    pub rule: String,
    pub state: RuleState,
    pub detail: String,
}

/// What a rule is judged on.
pub struct RuleInput<'a> {
    pub changed_files: &'a [String],
    /// Security step output (packages with their licences).
    pub security: &'a Value,
    /// Test step output (migrations).
    pub test: &'a Value,
    /// Users who approved the merge request.
    pub approved_by: &'a [String],
}

fn glob_match(globs: &[String], path: &str) -> bool {
    globs.iter().any(|g| {
        globset::Glob::new(g)
            .map(|g| g.compile_matcher().is_match(path))
            .unwrap_or(false)
    })
}

pub fn evaluate(rules: &[PolicyRule], input: &RuleInput<'_>) -> Vec<RuleOutcome> {
    let packages: Vec<&Value> = input.security["packages"]
        .as_array()
        .into_iter()
        .flatten()
        .collect();
    let migration_findings: Vec<&Value> = input.test["migrations"]["findings"]
        .as_array()
        .into_iter()
        .flatten()
        .collect();
    let migration_proofs: Vec<&Value> = input.test["migrations"]["proofs"]
        .as_array()
        .into_iter()
        .flatten()
        .collect();
    let touches_migrations = input
        .changed_files
        .iter()
        .any(|f| attestmr_analysis::migrations::is_migration(f));
    rules
        .iter()
        .map(|r| {
            let applies = (!r.paths.is_empty()
                && input.changed_files.iter().any(|f| glob_match(&r.paths, f)))
                || (r.new_dependency && !packages.is_empty())
                || (r.migrations && touches_migrations);
            if !applies {
                return RuleOutcome {
                    rule: r.name.clone(),
                    state: RuleState::NotApplicable,
                    detail: String::new(),
                };
            }
            let mut failed = Vec::new();
            let mut pending = Vec::new();
            if !r.licenses.is_empty() {
                for p in &packages {
                    let name = p["dependency"]["name"].as_str().unwrap_or("?");
                    if p["check"] == "license" || p["check"] == "unchecked" {
                        failed.push(format!("`{name}` has no approved licence"));
                    }
                }
            }
            if r.rollback {
                if migration_findings
                    .iter()
                    .any(|f| f["kind"] == "IRREVERSIBLE")
                {
                    failed.push("a migration cannot be rolled back".into());
                }
                if migration_proofs.iter().any(|p| {
                    matches!(
                        p["outcome"].as_str(),
                        Some("down_fails" | "data_lost" | "schema_not_restored")
                    )
                }) {
                    failed.push("rolling a migration back fails or loses data".into());
                }
            }
            if r.approvals > 0 {
                let counted = input
                    .approved_by
                    .iter()
                    .filter(|a| {
                        r.approvers.is_empty()
                            || r.approvers.iter().any(|x| {
                                x.trim_start_matches('@')
                                    .eq_ignore_ascii_case(a.trim_start_matches('@'))
                            })
                    })
                    .count() as u32;
                if counted < r.approvals {
                    pending.push(format!("{counted} of {} required approvals", r.approvals));
                }
            }
            let (state, detail) = if !failed.is_empty() {
                (RuleState::Failed, failed.join("; "))
            } else if !pending.is_empty() {
                (RuleState::Pending, pending.join("; "))
            } else {
                (RuleState::Passed, String::new())
            };
            RuleOutcome {
                rule: r.name.clone(),
                state,
                detail,
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn rule(name: &str) -> PolicyRule {
        PolicyRule {
            name: name.into(),
            paths: vec![],
            new_dependency: false,
            migrations: false,
            approvals: 0,
            approvers: vec![],
            licenses: vec![],
            rollback: false,
        }
    }

    #[test]
    fn rules_apply_pass_wait_and_fail() {
        let payments = PolicyRule {
            paths: vec!["src/payments/**".into()],
            approvals: 2,
            approvers: vec!["@alice".into(), "@bob".into()],
            ..rule("payments need two senior approvals")
        };
        let deps = PolicyRule {
            new_dependency: true,
            licenses: vec!["MIT".into()],
            ..rule("dependencies need an approved licence")
        };
        let rollback = PolicyRule {
            migrations: true,
            rollback: true,
            ..rule("migrations need a rollback plan")
        };
        let files = vec![
            "src/payments/charge.py".to_owned(),
            "db/migrations/002_x.up.sql".to_owned(),
        ];
        let security =
            json!({"packages": [{"dependency": {"name": "leftpad"}, "check": "license"}]});
        let test = json!({"migrations": {"findings": [{"kind": "IRREVERSIBLE"}], "proofs": []}});
        let out = evaluate(
            &[payments.clone(), deps, rollback],
            &RuleInput {
                changed_files: &files,
                security: &security,
                test: &test,
                approved_by: &["alice".into(), "carol".into()],
            },
        );
        assert_eq!(out[0].state, RuleState::Pending);
        assert_eq!(
            out[0].detail, "1 of 2 required approvals",
            "carol is not a listed approver"
        );
        assert_eq!(out[1].state, RuleState::Failed);
        assert_eq!(out[2].state, RuleState::Failed);
        let done = evaluate(
            &[payments],
            &RuleInput {
                changed_files: &files,
                security: &json!({}),
                test: &json!({}),
                approved_by: &["alice".into(), "@Bob".into()],
            },
        );
        assert_eq!(done[0].state, RuleState::Passed);
        let other = evaluate(
            &[rule("x")],
            &RuleInput {
                changed_files: &files,
                security: &json!({}),
                test: &json!({}),
                approved_by: &[],
            },
        );
        assert_eq!(other[0].state, RuleState::NotApplicable);
    }
}
