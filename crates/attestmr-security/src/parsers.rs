//! Parsers for scanners whose documented output is their own JSON.

use std::collections::BTreeSet;

use attestmr_core::Redactor;
use serde_json::Value;

use crate::finding::{Finding, Severity};

/// Bandit `-f json`: `results[]` with test_id, issue_severity, issue_text, filename, line_number, issue_cwe.
pub fn bandit(json: &str, redactor: &Redactor) -> Result<Vec<Finding>, String> {
    let v: Value =
        serde_json::from_str(json).map_err(|e| format!("bandit output is not JSON: {e}"))?;
    Ok(v.get("results")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .map(|r| {
            let s = |k: &str| r.get(k).and_then(Value::as_str).unwrap_or("").to_owned();
            let line = r
                .get("line_number")
                .and_then(Value::as_u64)
                .and_then(|n| u32::try_from(n).ok());
            let mut f = Finding::new(
                "bandit",
                &s("test_id"),
                Severity::parse(&s("issue_severity")),
                &s("filename"),
                line,
                redactor.redact_str(&s("issue_text")),
                &format!("{}", line.unwrap_or(0)),
            );
            f.cwe = r
                .pointer("/issue_cwe/id")
                .and_then(Value::as_u64)
                .map(|id| format!("CWE-{id}"));
            f.help_uri = r.get("more_info").and_then(Value::as_str).map(String::from);
            f
        })
        .collect())
}

/// ESLint `-f json`: one object per file with `messages[]` (ruleId, severity 1|2, message, line).
pub fn eslint(
    json: &str,
    redactor: &Redactor,
    rule_prefix: Option<&str>,
) -> Result<Vec<Finding>, String> {
    let v: Value =
        serde_json::from_str(json).map_err(|e| format!("eslint output is not JSON: {e}"))?;
    let mut out = Vec::new();
    for file in v.as_array().into_iter().flatten() {
        let path = file.get("filePath").and_then(Value::as_str).unwrap_or("");
        for m in file
            .get("messages")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            let Some(rule) = m.get("ruleId").and_then(Value::as_str) else {
                continue;
            };
            if rule_prefix.is_some_and(|p| !rule.starts_with(p)) {
                continue;
            }
            let severity = if m.get("severity").and_then(Value::as_u64) == Some(2) {
                Severity::Medium
            } else {
                Severity::Low
            };
            let line = m
                .get("line")
                .and_then(Value::as_u64)
                .and_then(|n| u32::try_from(n).ok());
            let text = m.get("message").and_then(Value::as_str).unwrap_or("");
            out.push(Finding::new(
                "eslint",
                rule,
                severity,
                path,
                line,
                redactor.redact_str(text),
                &format!("{}", line.unwrap_or(0)),
            ));
        }
    }
    Ok(out)
}

/// cargo-audit `--json`: `vulnerabilities.list[]` with advisory {id, title, url, cvss}, package {name, version}, versions.patched.
pub fn cargo_audit(json: &str) -> Result<Vec<Finding>, String> {
    let v: Value =
        serde_json::from_str(json).map_err(|e| format!("cargo-audit output is not JSON: {e}"))?;
    Ok(v.pointer("/vulnerabilities/list")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .map(|item| {
            let id = item
                .pointer("/advisory/id")
                .and_then(Value::as_str)
                .unwrap_or("RUSTSEC-unknown");
            let title = item
                .pointer("/advisory/title")
                .and_then(Value::as_str)
                .unwrap_or("");
            let name = item
                .pointer("/package/name")
                .and_then(Value::as_str)
                .unwrap_or("");
            let version = item
                .pointer("/package/version")
                .and_then(Value::as_str)
                .unwrap_or("");
            let patched: Vec<&str> = item
                .pointer("/versions/patched")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .collect();
            let fix = if patched.is_empty() {
                "no patched version".to_owned()
            } else {
                format!("upgrade to {}", patched.join(" or "))
            };
            let mut f = Finding::new(
                "cargo-audit",
                id,
                Severity::High,
                "Cargo.lock",
                None,
                format!("{name} {version}: {title} ({fix})"),
                &format!("{name}@{version}"),
            );
            f.help_uri = item
                .pointer("/advisory/url")
                .and_then(Value::as_str)
                .map(String::from);
            f
        })
        .collect())
}

/// One vulnerable package from OSV-Scanner `--format json`.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct OsvHit {
    pub lockfile: String,
    pub ecosystem: String,
    pub name: String,
    pub version: String,
    pub vuln_id: String,
}

/// OSV-Scanner JSON: `results[].source.path`, `packages[].package.{name,version,ecosystem}`, `vulnerabilities[].id`.
pub fn osv(json: &str) -> Result<BTreeSet<OsvHit>, String> {
    if json.trim().is_empty() {
        return Ok(BTreeSet::new());
    }
    let v: Value =
        serde_json::from_str(json).map_err(|e| format!("osv-scanner output is not JSON: {e}"))?;
    let mut out = BTreeSet::new();
    for r in v
        .get("results")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let lockfile = r
            .pointer("/source/path")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim_start_matches("/work/")
            .to_owned();
        for p in r
            .get("packages")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            let s = |k: &str| {
                p.pointer(&format!("/package/{k}"))
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned()
            };
            for vuln in p
                .get("vulnerabilities")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
            {
                if let Some(id) = vuln.get("id").and_then(Value::as_str) {
                    out.insert(OsvHit {
                        lockfile: lockfile.clone(),
                        ecosystem: s("ecosystem"),
                        name: s("name"),
                        version: s("version"),
                        vuln_id: id.to_owned(),
                    });
                }
            }
        }
    }
    Ok(out)
}

/// Vulnerabilities in head that base did not have: only new problems are reported.
pub fn osv_new(base: &BTreeSet<OsvHit>, head: &BTreeSet<OsvHit>) -> Vec<Finding> {
    let known: BTreeSet<(&str, &str)> = base
        .iter()
        .map(|h| (h.name.as_str(), h.vuln_id.as_str()))
        .collect();
    head.iter()
        .filter(|h| !known.contains(&(h.name.as_str(), h.vuln_id.as_str())))
        .map(|h| {
            let mut f = Finding::new(
                "osv-scanner",
                &h.vuln_id,
                Severity::High,
                &h.lockfile,
                None,
                format!(
                    "{} {} ({}) is affected by {}",
                    h.name, h.version, h.ecosystem, h.vuln_id
                ),
                &format!("{}@{}", h.name, h.version),
            );
            f.help_uri = Some(format!("https://osv.dev/vulnerability/{}", h.vuln_id));
            f
        })
        .collect()
}
