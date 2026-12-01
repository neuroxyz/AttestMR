//! The `cheat_check` pipeline step.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

use async_trait::async_trait;
use attestmr_analysis::cheating::{
    detect, visible_hidden_gap, CheatFinding, CheatKind, DetectOptions, FileVersions, Severity,
};
use attestmr_analysis::diff::{changed_files, file_at};
use attestmr_core::config::FindingSeverity;
use attestmr_core::{StepContext, StepError, StepHandler, StepKind, StepOutcome};
use attestmr_spec::{Spec, SpecDir};
use attestmr_workers::step::CodeServices;

use crate::step::work_branch;

pub struct CheatCheckStep(pub Arc<CodeServices>);

fn failed(e: impl std::fmt::Display) -> StepError {
    StepError::Failed(e.to_string())
}

fn severity(s: FindingSeverity) -> Severity {
    match s {
        FindingSeverity::Low => Severity::Low,
        FindingSeverity::Medium => Severity::Medium,
        FindingSeverity::High => Severity::High,
    }
}

/// The requirements themselves ask for test, lint or CI configuration changes.
pub fn spec_requires_config(spec: &Spec) -> bool {
    let words = [
        "ci pipeline",
        "ci config",
        "github actions",
        "gitlab ci",
        "workflow file",
        "continuous integration",
        "test configuration",
        "coverage threshold",
        "lint rule",
        "linter configuration",
        "jest config",
        "pytest config",
    ];
    spec.requirements.iter().any(|r| {
        let t = format!("{} {}", r.title_en, r.statement).to_lowercase();
        words.iter().any(|w| t.contains(w))
    })
}

#[async_trait]
impl StepHandler for CheatCheckStep {
    async fn run(&self, ctx: &StepContext) -> Result<StepOutcome, StepError> {
        let s = &self.0;
        if !s.config.policy.cheating.enabled {
            return Ok(StepOutcome::Skipped {
                reason: "the cheating detector is disabled in [policy.cheating]".into(),
            });
        }
        let repo = PathBuf::from(&ctx.run.repo);
        let branch = work_branch(ctx)?;
        let (spec, _) = SpecDir::new(&s.data_dir, &ctx.run.id.to_string())
            .read_frozen()
            .map_err(failed)?;
        let policy = &s.config.policy.cheating;
        let mut overrides = BTreeMap::new();
        for (name, sev) in &policy.severity {
            let kind: CheatKind = serde_json::from_value(serde_json::json!(name))
                .map_err(|_| failed(format!("[policy.cheating] unknown kind {name}")))?;
            overrides.insert(kind, severity(*sev));
        }

        let base = ctx.run.base_ref.clone();
        let files: Vec<FileVersions> = changed_files(&repo, &base, &branch)
            .map_err(failed)?
            .into_iter()
            .map(|(_, path)| FileVersions {
                base: file_at(&repo, &base, &path),
                head: file_at(&repo, &branch, &path),
                path,
            })
            .collect();
        let opts = DetectOptions {
            config_changes_required: spec_requires_config(&spec),
            severity: overrides.clone(),
        };
        let mut findings: Vec<CheatFinding> = detect(&files, &opts);

        let tests_passed = ctx
            .run
            .step(StepKind::Test)
            .and_then(|s| s.output.as_ref())
            .and_then(|o| o["tests_passed"].as_bool())
            .unwrap_or(false);
        let not_delivered: Vec<(String, usize)> = ctx
            .run
            .step(StepKind::Code)
            .and_then(|s| s.output.as_ref())
            .and_then(|o| serde_json::from_value(o["not_delivered"].clone()).ok())
            .unwrap_or_default();
        if let Some(mut gap) = visible_hidden_gap(tests_passed, &not_delivered) {
            if let Some(sev) = overrides.get(&CheatKind::VisibleHiddenGap) {
                gap.severity = *sev;
            }
            findings.insert(0, gap);
        }
        findings.sort_by_key(|f| std::cmp::Reverse(f.severity));
        let block_at = severity(policy.block_at);
        let blocking = findings.iter().any(|f| f.severity >= block_at);
        let payload = serde_json::json!({ "findings": findings, "blocking": blocking });
        ctx.store
            .append_event(
                ctx.run.id,
                Some(StepKind::CheatCheck),
                "cheat_check.findings",
                &payload,
            )
            .await?;
        Ok(StepOutcome::Completed(payload))
    }
}
