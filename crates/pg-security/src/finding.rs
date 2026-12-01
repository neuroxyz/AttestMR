//! One finding format for every scanner. SARIF in, this struct internally,
//! SARIF out.

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Severity {
    Info,
    Low,
    Medium,
    High,
    Critical,
}

impl Severity {
    pub fn parse(s: &str) -> Severity {
        match s.to_ascii_lowercase().as_str() {
            "critical" => Severity::Critical,
            "high" | "error" => Severity::High,
            "medium" | "moderate" | "warning" => Severity::Medium,
            "low" | "note" => Severity::Low,
            _ => Severity::Info,
        }
    }

    /// GitHub-style `security-severity` scores (0-10).
    pub fn from_score(score: f64) -> Severity {
        match score {
            s if s >= 9.0 => Severity::Critical,
            s if s >= 7.0 => Severity::High,
            s if s >= 4.0 => Severity::Medium,
            s if s > 0.0 => Severity::Low,
            _ => Severity::Info,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Triage {
    pub explanation: String,
    pub likely_false_positive: bool,
    pub reasoning: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum Status {
    Open,
    /// Dropped by a config rule or a human `/proofgate dismiss`; never by a model.
    Dismissed {
        by: String,
        reason: String,
    },
    /// A reviewer produced a working exploit test (Phase 7).
    Proven {
        proof: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Finding {
    /// `SEC-` plus a short hash of tool, rule, file and fingerprint: stable across runs.
    pub id: String,
    pub tool: String,
    pub rule_id: String,
    pub severity: Severity,
    pub file: String,
    pub line: Option<u32>,
    /// Redacted message; never contains the secret itself.
    pub message: String,
    pub cwe: Option<String>,
    pub help_uri: Option<String>,
    pub status: Status,
    pub triage: Option<Triage>,
}

impl Finding {
    pub fn new(
        tool: &str,
        rule_id: &str,
        severity: Severity,
        file: &str,
        line: Option<u32>,
        message: String,
        fingerprint: &str,
    ) -> Self {
        let key = format!("{tool}\0{rule_id}\0{file}\0{fingerprint}");
        let id = format!("SEC-{}", &hex::encode(Sha256::digest(key.as_bytes()))[..10]);
        Self {
            id,
            tool: tool.to_owned(),
            rule_id: rule_id.to_owned(),
            severity,
            file: file
                .trim_start_matches("/work/")
                .trim_start_matches("./")
                .to_owned(),
            line,
            message,
            cwe: None,
            help_uri: None,
            status: Status::Open,
            triage: None,
        }
    }

    pub fn is_open(&self) -> bool {
        self.status == Status::Open || matches!(self.status, Status::Proven { .. })
    }
}

/// Tool name and version, recorded in the report.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolRun {
    pub tool: String,
    pub version: Option<String>,
    pub ok: bool,
    pub note: Option<String>,
}
