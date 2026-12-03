//! The `risk` pipeline step: score the change and pick its route.

use std::path::PathBuf;
use std::sync::Arc;

use async_trait::async_trait;
use attestmr_analysis::diff::{changed_files, changed_lines};
use attestmr_analysis::risk::{score, GateCounts, RiskInput};
use attestmr_core::{StepContext, StepError, StepHandler, StepKind, StepOutcome};
use attestmr_workers::step::CodeServices;

use crate::step::work_branch;
use crate::visible::clone_branch;

pub struct RiskStep(pub Arc<CodeServices>);

fn failed(e: impl std::fmt::Display) -> StepError {
    StepError::Failed(e.to_string())
}

fn count(ctx: &StepContext, kind: StepKind, filter_open: bool) -> usize {
    ctx.run
        .step(kind)
        .and_then(|s| s.output.as_ref())
        .and_then(|o| o["findings"].as_array())
        .map_or(0, |a| {
            a.iter()
                .filter(|f| !filter_open || f["status"]["state"] == "open")
                .count()
        })
}

#[async_trait]
impl StepHandler for RiskStep {
    async fn run(&self, ctx: &StepContext) -> Result<StepOutcome, StepError> {
        let s = &self.0;
        let repo = PathBuf::from(&ctx.run.repo);
        let branch = work_branch(ctx)?;
        let tmp = tempfile::tempdir().map_err(failed)?;
        let head = tmp.path().join("head");
        clone_branch(&repo, &branch, &head).await.map_err(failed)?;
        let changed = changed_lines(&repo, &ctx.run.base_ref, &branch).map_err(failed)?;
        let files: Vec<String> = changed_files(&repo, &ctx.run.base_ref, &branch)
            .map_err(failed)?
            .into_iter()
            .filter(|(st, _)| *st != 'D')
            .map(|(_, p)| p)
            .collect();
        let cache = s.data_dir.join("cache").join("symbols");
        let report = score(&RiskInput {
            repo: &repo,
            head_dir: &head,
            head: &branch,
            changed: &changed,
            changed_files: &files,
            sensitive_globs: &s.config.paths.sensitive,
            gates: GateCounts {
                cheating_findings: count(ctx, StepKind::CheatCheck, false),
                security_findings: count(ctx, StepKind::Security, true),
            },
            cache_dir: Some(&cache),
        });
        let route = s
            .config
            .policy
            .route(report.score)
            .cloned()
            .ok_or_else(|| failed("no routing rule applies"))?;
        let mut approvers: Vec<String> = s.config.policy.required_approvers.clone();
        for a in &route.approvers {
            if a == "codeowners" {
                approvers.extend(report.owners.iter().cloned());
            } else {
                approvers.push(a.clone());
            }
        }
        approvers.sort();
        approvers.dedup();
        // What model reviews often miss, found without one: queries in
        // loops, removed functions still called, duplicated helpers.
        let blind_spots = attestmr_analysis::diff::file_versions(&repo, &ctx.run.base_ref, &branch)
            .map(|versions| {
                let sources = attestmr_analysis::scope::blindspot_sources(
                    &repo,
                    &branch,
                    &versions,
                    128 << 20,
                );
                attestmr_analysis::blindspots::analyse(&versions, &changed, &sources)
            })
            .unwrap_or_default();
        let payload = serde_json::json!({
            "score": report.score,
            "factors": report.factors,
            "route": route.name,
            "reviewers": route.reviewers,
            "judge": route.judge,
            "mutation_required": route.mutation_required,
            "required_approvers": approvers,
            "owners": report.owners,
            "changed_symbols": report.changed_symbols,
            "sensitive_files": report.sensitive_files,
            "blind_spots": blind_spots,
            "impact": attestmr_analysis::codemap::build(&repo, &ctx.run.base_ref, &branch, &changed),
        });
        ctx.store
            .append_event(ctx.run.id, Some(StepKind::Risk), "risk.score", &payload)
            .await?;
        Ok(StepOutcome::Completed(payload))
    }
}
