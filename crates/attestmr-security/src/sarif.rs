//! SARIF 2.1.0 import and export.

use attestmr_core::Redactor;
use serde_json::{json, Value};

use crate::finding::{Finding, Severity};

/// Findings from a SARIF log. Messages are redacted: secret scanners put the
/// match into the message text.
pub fn import(sarif: &str, redactor: &Redactor) -> Result<(Vec<Finding>, Option<String>), String> {
    let v: Value = serde_json::from_str(sarif).map_err(|e| format!("not SARIF JSON: {e}"))?;
    let mut out = Vec::new();
    let mut version = None;
    for run in v
        .get("runs")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let driver = run.pointer("/tool/driver").cloned().unwrap_or(Value::Null);
        let tool = driver
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or("unknown")
            .to_lowercase();
        version = version.or_else(|| {
            driver
                .get("version")
                .or_else(|| driver.get("semanticVersion"))
                .and_then(Value::as_str)
                .map(String::from)
        });
        let rules = driver
            .get("rules")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        for r in run
            .get("results")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            let rule_id = r
                .get("ruleId")
                .and_then(Value::as_str)
                .unwrap_or("unknown")
                .to_owned();
            let rule = r
                .get("ruleIndex")
                .and_then(Value::as_u64)
                .and_then(|i| rules.get(i as usize))
                .or_else(|| {
                    rules
                        .iter()
                        .find(|x| x.get("id").and_then(Value::as_str) == Some(&rule_id))
                });
            let score = rule
                .and_then(|x| x.pointer("/properties/security-severity"))
                .and_then(|s| {
                    s.as_str()
                        .and_then(|s| s.parse::<f64>().ok())
                        .or_else(|| s.as_f64())
                });
            let level = r
                .get("level")
                .and_then(Value::as_str)
                .or_else(|| {
                    rule.and_then(|x| x.pointer("/defaultConfiguration/level"))
                        .and_then(Value::as_str)
                })
                .unwrap_or("warning");
            let severity = score
                .map(Severity::from_score)
                .unwrap_or_else(|| Severity::parse(level));
            let loc = r.pointer("/locations/0/physicalLocation");
            let file = loc
                .and_then(|l| l.pointer("/artifactLocation/uri"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            let line = loc
                .and_then(|l| l.pointer("/region/startLine"))
                .and_then(Value::as_u64)
                .and_then(|n| u32::try_from(n).ok());
            let text = r
                .pointer("/message/text")
                .and_then(Value::as_str)
                .unwrap_or("");
            let fingerprint = r
                .get("partialFingerprints")
                .and_then(Value::as_object)
                .and_then(|m| m.values().next())
                .and_then(Value::as_str)
                .map(String::from)
                .unwrap_or_else(|| format!("{}", line.unwrap_or(0)));
            let mut f = Finding::new(
                &tool,
                &rule_id,
                severity,
                &file,
                line,
                redactor.redact_str(text),
                &redactor.redact_str(&fingerprint),
            );
            f.help_uri = rule
                .and_then(|x| x.get("helpUri"))
                .and_then(Value::as_str)
                .map(String::from);
            f.cwe = rule
                .and_then(|x| x.pointer("/properties/tags"))
                .and_then(Value::as_array)
                .and_then(|tags| {
                    tags.iter()
                        .filter_map(Value::as_str)
                        .find(|t| t.to_ascii_uppercase().contains("CWE"))
                })
                .map(String::from);
            out.push(f);
        }
    }
    Ok((out, version))
}

fn level(s: Severity) -> &'static str {
    match s {
        Severity::Critical | Severity::High => "error",
        Severity::Medium => "warning",
        _ => "note",
    }
}

/// One SARIF run per tool, for upload to forges' code-scanning views.
pub fn export(findings: &[Finding]) -> Value {
    let mut tools: Vec<&str> = findings.iter().map(|f| f.tool.as_str()).collect();
    tools.sort_unstable();
    tools.dedup();
    let runs: Vec<Value> = tools
        .into_iter()
        .map(|tool| {
            let results: Vec<Value> = findings
                .iter()
                .filter(|f| f.tool == tool)
                .map(|f| {
                    json!({
                        "ruleId": f.rule_id,
                        "level": level(f.severity),
                        "message": { "text": f.message },
                        "locations": [{ "physicalLocation": { "artifactLocation": { "uri": f.file }, "region": { "startLine": f.line.unwrap_or(1) } } }],
                        "partialFingerprints": { "attestmrId": f.id },
                        "properties": { "attestmrStatus": f.status, "severity": f.severity }
                    })
                })
                .collect();
            json!({ "tool": { "driver": { "name": tool } }, "results": results })
        })
        .collect();
    json!({ "version": "2.1.0", "$schema": "https://json.schemastore.org/sarif-2.1.0.json", "runs": runs })
}
