//! Model triage of scanner findings: an explanation and a false-positive
//! opinion per finding. The opinion is shown to people; it never changes a
//! finding's status. Only config rules and humans dismiss findings.

use std::path::Path;

use attestmr_core::Role;
use attestmr_llm::{
    complete_structured, untrusted_block, CompletionRequest, LlmProvider, DATA_POLICY,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::finding::{Finding, Triage};

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct TriageBatch {
    pub items: Vec<TriageItem>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct TriageItem {
    /// The finding id as given.
    pub id: String,
    /// One or two plain sentences on what the finding means for this code.
    pub explanation: String,
    pub likely_false_positive: bool,
    pub reasoning: String,
}

const BATCH: usize = 25;
const SYSTEM: &str = "You triage security scanner findings for a code reviewer. For each finding, explain plainly what it \
means for this code and say whether it is likely a false positive, with your reasoning. Your opinion is advisory: the \
finding stays open whatever you say.";

fn snippet(root: &Path, f: &Finding) -> String {
    let Some(line) = f.line else {
        return String::new();
    };
    let Ok(text) = std::fs::read_to_string(root.join(&f.file)) else {
        return String::new();
    };
    let start = line.saturating_sub(4) as usize;
    text.lines()
        .enumerate()
        .skip(start)
        .take(8)
        .map(|(i, l)| format!("{:>5} {l}\n", i + 1))
        .collect()
}

/// Adds triage to `findings` in place. Returns how many were triaged.
pub async fn triage(
    findings: &mut [Finding],
    head: &Path,
    provider: &dyn LlmProvider,
) -> Result<usize, attestmr_llm::LlmError> {
    let mut done = 0;
    let ids: Vec<String> = findings
        .iter()
        .filter(|f| f.is_open())
        .map(|f| f.id.clone())
        .collect();
    for chunk in ids.chunks(BATCH) {
        let mut body = String::new();
        for id in chunk {
            let Some(f) = findings.iter().find(|f| &f.id == id) else {
                continue;
            };
            body.push_str(&format!(
                "id: {}\ntool: {}\nrule: {}\nseverity: {:?}\nlocation: {}:{}\nmessage: {}\ncode:\n{}\n---\n",
                f.id, f.tool, f.rule_id, f.severity, f.file, f.line.unwrap_or(0), f.message, snippet(head, f)
            ));
        }
        let req = CompletionRequest::new(Role::Triage)
            .system(format!("{SYSTEM}\n\n{DATA_POLICY}"))
            .user(format!(
                "Findings:\n{}",
                untrusted_block("scanner findings and repository code", &body)
            ));
        let batch = complete_structured::<TriageBatch>(provider, req)
            .await?
            .value;
        for item in batch.items {
            // Ids the model invents match nothing and are ignored.
            if let Some(f) = findings
                .iter_mut()
                .find(|f| f.id == item.id && chunk.contains(&f.id))
            {
                f.triage = Some(Triage {
                    explanation: item.explanation,
                    likely_false_positive: item.likely_false_positive,
                    reasoning: item.reasoning,
                });
                done += 1;
            }
        }
    }
    Ok(done)
}
