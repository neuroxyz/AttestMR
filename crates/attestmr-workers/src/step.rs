//! The `code` pipeline step: drive the configured agent in a fresh worktree,
//! apply guardrails, commit as the bot, run the sealed hidden tests, and retry
//! with limited feedback.

use std::path::PathBuf;
use std::sync::Arc;

use async_trait::async_trait;
use attestmr_core::config::Config;
use attestmr_core::{
    Redactor, StepContext, StepError, StepHandler, StepKind, StepOutcome, UsageRecord, Usd,
};
use attestmr_sandbox::Sandbox;
use attestmr_spec::hidden::{
    coder_feedback, read_suite, render_feedback, run_against_branch, HiddenSuite,
};
use attestmr_spec::{Spec, SpecDir};
use serde::Serialize;

use crate::adapters::adapter_for;
use crate::guardrails::{self, GuardrailConfig, Violation};
use crate::task::Task;
use crate::worker::{Worker, WorkerResult};
use crate::worktree::{commit_message, slug, Worktree};

pub struct CodeServices {
    pub config: Config,
    pub data_dir: PathBuf,
    pub sandbox: Arc<dyn Sandbox>,
    pub redactor: Redactor,
}

pub struct CodeStep(pub Arc<CodeServices>);

fn failed(e: impl std::fmt::Display) -> StepError {
    StepError::Failed(e.to_string())
}

/// The run's worktree on its work branch, created or reused.
pub async fn open_worktree(
    s: &CodeServices,
    ctx: &StepContext,
    spec: &Spec,
) -> Result<Worktree, StepError> {
    let title = spec
        .requirements
        .first()
        .map(|r| r.title_en.clone())
        .unwrap_or_default();
    let wt = Worktree::create(
        &PathBuf::from(&ctx.run.repo),
        &s.data_dir.join("worktrees"),
        &ctx.run.id.to_string(),
        &slug(&title),
        &ctx.run.base_ref,
    )
    .await
    .map_err(failed)?;
    // A resumed attempt may have left uncommitted agent output behind.
    wt.reset().await.map_err(failed)?;
    Ok(wt)
}

/// What one agent attempt produced after guardrails.
pub struct AttemptOutcome {
    pub result: WorkerResult,
    pub violations: Vec<Violation>,
    pub commit: Option<String>,
}

/// One agent run on `wt`: budget check, run, cost record, guardrails (blocking
/// violations reverted), and a bot commit of what remains. `None` when the
/// agent tampered with `.git`; the worktree is then reset.
pub async fn agent_attempt(
    s: &CodeServices,
    ctx: &StepContext,
    spec: &Spec,
    wt: &Worktree,
    feedback: Vec<String>,
    attempt: u32,
    step: StepKind,
) -> Result<Option<AttemptOutcome>, StepError> {
    let workers = &s.config.workers;
    let name = workers
        .default
        .clone()
        .ok_or_else(|| failed("no [workers] default agent is configured"))?;
    let agent = workers
        .agents
        .get(&name)
        .cloned()
        .ok_or_else(|| failed(format!("unknown agent {name}")))?;
    let adapter = adapter_for(agent.kind)
        .ok_or_else(|| failed(format!("no adapter for {:?}", agent.kind)))?;
    let guard = GuardrailConfig::new(
        &s.config.paths.allowed,
        workers.max_binary_kb * 1024,
        guardrails::spec_requires_ci(spec),
    )
    .map_err(StepError::Failed)?;
    let run_id = ctx.run.id.to_string();
    let worker = Worker {
        adapter,
        agent: agent.clone(),
        sandbox: s.sandbox.clone(),
        sandbox_config: s.config.sandbox.clone(),
        redactor: s.redactor.clone(),
        transcripts_dir: s.data_dir.join("transcripts").join(&run_id),
    };
    let estimate = agent
        .max_budget_usd
        .map(Usd::from_dollars)
        .unwrap_or(Usd::ZERO);
    ctx.ledger.check(step, estimate)?;
    let task = Task {
        spec: spec.clone(),
        project: s.config.project.clone(),
        allowed_paths: s.config.paths.allowed.clone(),
        feedback,
        attempt,
    };
    let scratch = s
        .data_dir
        .join("runs")
        .join(&run_id)
        .join(format!("{step}-attempt-{attempt}"));
    let prepared = worker.prepare(wt, &task, &scratch).map_err(failed)?;
    let result = match worker.run(&prepared).await {
        Ok(r) => r,
        Err(crate::WorkerError::GitTampered) => {
            wt.reset().await.map_err(failed)?;
            return Ok(None);
        }
        Err(e) => return Err(failed(e)),
    };
    let cost = result
        .cost_estimate
        .map(Usd::from_dollars)
        .unwrap_or(Usd::ZERO);
    ctx.ledger
        .record(
            step,
            &UsageRecord {
                provider: name,
                model: agent.model.clone().unwrap_or_default(),
                role: "coder".into(),
                input_tokens: 0,
                output_tokens: 0,
                cache_read_tokens: 0,
                cache_write_tokens: 0,
                cost,
            },
        )
        .await?;
    let violations = guardrails::check(&wt.path, &result.changed_files, &guard);
    let rejected: Vec<_> = result
        .changed_files
        .iter()
        .filter(|c| violations.iter().any(|v| v.blocking && v.path == c.path))
        .cloned()
        .collect();
    wt.revert(&rejected).await.map_err(failed)?;
    let reqs: Vec<(String, String)> = spec
        .requirements
        .iter()
        .map(|r| (r.id.clone(), r.title_en.clone()))
        .collect();
    let commit = wt
        .commit(
            &commit_message(&reqs),
            &workers.bot_name,
            &workers.bot_email,
        )
        .await
        .map_err(failed)?;
    Ok(Some(AttemptOutcome {
        result,
        violations,
        commit,
    }))
}

#[derive(Debug, Serialize)]
struct Attempt {
    attempt: u32,
    exit: Option<i32>,
    timed_out: bool,
    agent_error: Option<String>,
    changed_files: usize,
    commit: Option<String>,
    violations: Vec<Violation>,
    /// Criteria failing after this attempt (requirement and criterion number only).
    hidden_failing: Vec<(String, usize)>,
    cost_usd: Option<f64>,
}

#[async_trait]
impl StepHandler for CodeStep {
    async fn run(&self, ctx: &StepContext) -> Result<StepOutcome, StepError> {
        let s = &self.0;
        let run_id = ctx.run.id.to_string();
        let (spec, _) = SpecDir::new(&s.data_dir, &run_id)
            .read_frozen()
            .map_err(failed)?;
        let name = s
            .config
            .workers
            .default
            .clone()
            .ok_or_else(|| failed("no [workers] default agent is configured"))?;

        let suite: Option<HiddenSuite> = {
            let key_env = &s.config.policy.hidden_tests.seal_key_env;
            read_suite(&s.data_dir, &run_id, std::env::var(key_env).ok().as_deref())
                .map_err(|e| failed(format!("cannot open the sealed hidden tests: {e}")))?
        };

        let repo = PathBuf::from(&ctx.run.repo);
        let wt = open_worktree(s, ctx, &spec).await?;
        let max_attempts = 1 + s.config.policy.hidden_tests.max_retries;
        let mut feedback: Vec<String> = Vec::new();
        let mut attempts = Vec::new();
        let mut commits = Vec::new();
        let mut delivered = suite.is_none();

        for attempt in 1..=max_attempts {
            let Some(outcome) = agent_attempt(
                s,
                ctx,
                &spec,
                &wt,
                feedback.clone(),
                attempt,
                StepKind::Code,
            )
            .await?
            else {
                feedback = vec![
                    "- The previous attempt modified .git; all of its changes were discarded."
                        .into(),
                ];
                continue;
            };
            let AttemptOutcome {
                result,
                violations,
                commit,
            } = outcome;
            commits.extend(commit.clone());

            feedback = guardrails::feedback(&violations);
            if result.timed_out {
                feedback
                    .push("- The previous attempt ran out of time; work in smaller steps.".into());
            }
            let mut hidden_failing = Vec::new();
            if let Some(suite) = &suite {
                if commits.is_empty() {
                    feedback.push("- No changes were made yet.".into());
                } else {
                    let hidden = run_against_branch(
                        suite,
                        &spec,
                        &repo,
                        &wt.branch,
                        &s.config.project.service_view(),
                        s.sandbox.as_ref(),
                        &s.config.sandbox,
                    )
                    .await
                    .map_err(failed)?;
                    if let Some(e) = &hidden.infrastructure_error {
                        return Err(failed(format!("hidden tests could not run: {e}")));
                    }
                    hidden_failing = hidden
                        .criteria
                        .iter()
                        .filter(|c| c.tests > 0 && !c.passed)
                        .map(|c| (c.requirement.clone(), c.criterion))
                        .collect();
                    let items = coder_feedback(&hidden);
                    delivered = items.is_empty();
                    if !delivered {
                        feedback.push(render_feedback(&items));
                    }
                }
            }
            let record = Attempt {
                attempt,
                exit: result.exit,
                timed_out: result.timed_out,
                agent_error: result.report.error.clone(),
                changed_files: result.changed_files.len(),
                commit,
                violations,
                hidden_failing,
                cost_usd: result.cost_estimate,
            };
            ctx.store
                .append_event(
                    ctx.run.id,
                    Some(StepKind::Code),
                    "code.attempt",
                    &serde_json::to_value(&record).map_err(failed)?,
                )
                .await?;
            attempts.push(record);
            if delivered && !commits.is_empty() {
                break;
            }
        }

        if !s.config.workers.keep_worktrees {
            wt.remove().await.map_err(failed)?;
        }
        if commits.is_empty() {
            return Err(failed(format!(
                "the {name} agent made no acceptable changes in {} attempt(s)",
                attempts.len()
            )));
        }
        let last_failing = attempts
            .last()
            .map(|a| a.hidden_failing.clone())
            .unwrap_or_default();
        let hidden_state = match (&suite, last_failing.is_empty()) {
            (None, _) => "none",
            (Some(_), true) => "passing",
            (Some(_), false) => "failing",
        };
        Ok(StepOutcome::Completed(serde_json::json!({
            "agent": name,
            "branch": wt.branch,
            "commits": commits,
            "attempts": attempts.len(),
            "hidden_tests": hidden_state,
            "not_delivered": last_failing,
            "flags": attempts.iter().flat_map(|a| a.violations.iter().filter(|v| !v.blocking).cloned()).collect::<Vec<_>>(),
        })))
    }
}
