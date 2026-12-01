//! Dismissals and the gate decision.

use attestmr_core::config::{DismissRule, SecurityConfig};
use globset::Glob;
use serde::{Deserialize, Serialize};

use crate::finding::{Finding, Severity, Status};
use crate::packages::PackageFinding;

/// A human `/attestmr dismiss <id> <reason>`, recorded as an event.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HumanDismissal {
    pub finding: String,
    pub by: String,
    pub reason: String,
}

pub const DISMISS_EVENT: &str = "security.dismissed";

fn rule_matches(rule: &DismissRule, f: &Finding) -> bool {
    let tool = rule
        .tool
        .as_ref()
        .is_none_or(|t| t.eq_ignore_ascii_case(&f.tool));
    let id = rule.rule.as_ref().is_none_or(|r| r == &f.rule_id);
    let path = rule.path.as_ref().is_none_or(|p| {
        Glob::new(p)
            .map(|g| g.compile_matcher().is_match(&f.file))
            .unwrap_or(false)
    });
    // A rule must name something; an empty rule would silence everything.
    (rule.tool.is_some() || rule.rule.is_some() || rule.path.is_some()) && tool && id && path
}

pub fn apply_dismissals(
    findings: &mut [Finding],
    rules: &[DismissRule],
    humans: &[HumanDismissal],
) {
    for f in findings.iter_mut() {
        if let Some(h) = humans.iter().rev().find(|h| h.finding == f.id) {
            f.status = Status::Dismissed {
                by: h.by.clone(),
                reason: h.reason.clone(),
            };
        } else if let Some(r) = rules.iter().find(|r| rule_matches(r, f)) {
            f.status = Status::Dismissed {
                by: "config".into(),
                reason: r.reason.clone(),
            };
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GateDecision {
    pub blocking: Vec<String>,
    pub warnings: Vec<String>,
}

impl GateDecision {
    pub fn blocks(&self) -> bool {
        !self.blocking.is_empty()
    }
}

pub fn decide(
    cfg: &SecurityConfig,
    findings: &[Finding],
    packages: &[PackageFinding],
) -> GateDecision {
    let block: Vec<Severity> = cfg
        .block_severities
        .iter()
        .map(|s| Severity::parse(s))
        .collect();
    let mut d = GateDecision::default();
    for f in findings.iter().filter(|f| f.is_open()) {
        if block.contains(&f.severity) {
            d.blocking.push(f.id.clone());
        } else {
            d.warnings.push(f.id.clone());
        }
    }
    for p in packages {
        let label = format!(
            "{}:{}",
            p.dependency.name,
            serde_json::to_value(&p.check)
                .ok()
                .and_then(|v| v["check"].as_str().map(String::from))
                .unwrap_or_default()
        );
        if p.blocking || block.contains(&p.severity) {
            d.blocking.push(label);
        } else {
            d.warnings.push(label);
        }
    }
    d
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::finding::Triage;

    fn finding(rule: &str, file: &str, sev: Severity) -> Finding {
        Finding::new("semgrep", rule, sev, file, Some(1), "m".into(), "x")
    }

    #[test]
    fn a_model_opinion_never_dismisses() {
        let mut f = finding("r", "src/a.py", Severity::High);
        f.triage = Some(Triage {
            explanation: "e".into(),
            likely_false_positive: true,
            reasoning: "test fixture".into(),
        });
        let mut all = vec![f];
        apply_dismissals(&mut all, &[], &[]);
        assert_eq!(all[0].status, Status::Open);
        assert!(decide(&SecurityConfig::default(), &all, &[]).blocks());
    }

    #[test]
    fn config_rules_and_humans_dismiss() {
        let mut all = vec![
            finding("r1", "scripts/dev.py", Severity::High),
            finding("r2", "src/a.py", Severity::High),
            finding("r3", "src/b.py", Severity::Medium),
        ];
        let rules = vec![
            DismissRule {
                tool: None,
                rule: Some("r1".into()),
                path: Some("scripts/**".into()),
                reason: "dev-only script".into(),
            },
            DismissRule {
                tool: None,
                rule: None,
                path: None,
                reason: "matches nothing".into(),
            },
        ];
        let humans = vec![HumanDismissal {
            finding: all[1].id.clone(),
            by: "alice".into(),
            reason: "input is validated upstream".into(),
        }];
        apply_dismissals(&mut all, &rules, &humans);
        assert!(matches!(&all[0].status, Status::Dismissed { by, .. } if by == "config"));
        assert!(matches!(&all[1].status, Status::Dismissed { by, .. } if by == "alice"));
        let d = decide(&SecurityConfig::default(), &all, &[]);
        assert!(!d.blocks(), "{d:?}");
        assert_eq!(d.warnings, vec![all[2].id.clone()]);
    }
}
