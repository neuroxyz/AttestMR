//! The `test` pipeline step: the repository's own commands on the work branch,
//! coverage of changed lines, and a request for missing tests when it is low.

use std::path::PathBuf;
use std::sync::Arc;

use async_trait::async_trait;
use attestmr_core::{StepContext, StepError, StepHandler, StepKind, StepOutcome};
use attestmr_spec::SpecDir;
use attestmr_workers::step::{agent_attempt, open_worktree, CodeServices};

use crate::coverage::{changed_coverage, ChangedCoverage};
use crate::visible::{run_visible, VisibleRun};

pub struct TestStep(pub Arc<CodeServices>);

fn failed(e: impl std::fmt::Display) -> StepError {
    StepError::Failed(e.to_string())
}

/// Test files don't need coverage of their own.
pub fn is_test_path(path: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or(path);
    path.split('/')
        .any(|c| matches!(c, "tests" | "test" | "__tests__" | "spec"))
        || name.starts_with("test_")
        || name.ends_with("_test.py")
        || name.contains(".test.")
        || name.contains(".spec.")
}

/// The work branch recorded by the code step.
pub fn work_branch(ctx: &StepContext) -> Result<String, StepError> {
    ctx.run
        .step(StepKind::Code)
        .and_then(|s| s.output.as_ref())
        .and_then(|o| o["branch"].as_str())
        .map(String::from)
        .ok_or_else(|| failed("the code step recorded no work branch"))
}

#[async_trait]
impl StepHandler for TestStep {
    async fn run(&self, ctx: &StepContext) -> Result<StepOutcome, StepError> {
        let s = &self.0;
        let repo = PathBuf::from(&ctx.run.repo);
        let branch = work_branch(ctx)?;
        let policy = &s.config.policy.quality;

        let measure = || async {
            let services =
                crate::visible::project_services(&repo, &ctx.run.base_ref, &s.config.project)
                    .map_err(failed)?;
            let changed = attestmr_analysis::diff::changed_lines(&repo, &ctx.run.base_ref, &branch)
                .map_err(failed)?;
            // In a monorepo, each component the change touches is built and
            // tested with its own toolchain, from its own folder.
            let files: Vec<String> = changed.touched().keys().cloned().collect();
            // On a large suite, only the tests that name the changed code.
            let related = policy.test_scope == attestmr_core::config::MutationScope::Related;
            let head = tempfile::tempdir().map_err(failed)?;
            if related {
                crate::visible::clone_branch(&repo, &branch, head.path())
                    .await
                    .map_err(failed)?;
            }
            let mut narrowed = false;
            let mut visible = VisibleRun::default();
            for (name, mut project) in s.config.project.touched(&files) {
                if related {
                    for c in &mut project.lint_commands {
                        if let Some(n) = crate::related_tests::narrow_lint(c, &files) {
                            *c = n;
                        }
                    }
                    for c in &mut project.test_commands {
                        if let Some(n) = crate::related_tests::narrow_command(
                            c,
                            head.path(),
                            &files,
                            &is_test_path,
                        ) {
                            *c = n;
                            narrowed = true;
                        }
                    }
                }
                let part: VisibleRun = run_visible(
                    &repo,
                    &branch,
                    &project,
                    s.sandbox.as_ref(),
                    &s.config.sandbox,
                    &s.redactor,
                    &services,
                )
                .await
                .map_err(failed)?;
                let folder = s
                    .config
                    .project
                    .components
                    .iter()
                    .find(|c| c.name == name)
                    .map(|c| c.path.trim_matches('/').to_owned())
                    .filter(|p| !p.is_empty() && p != ".");
                visible.merge(part, folder.as_deref());
            }
            let coverage: Option<ChangedCoverage> = visible
                .coverage
                .as_ref()
                .map(|m| changed_coverage(m, &changed, is_test_path));
            Ok::<_, StepError>((visible, coverage, narrowed))
        };
        let (mut visible, mut coverage, mut narrowed) = measure().await?;
        let mut added_tests = 0;

        while coverage
            .as_ref()
            .is_some_and(|c| c.ratio() < policy.min_changed_line_coverage)
            && added_tests < policy.add_tests_attempts
        {
            let Some(cov) = coverage.as_ref() else { break };
            let (spec, _) = SpecDir::new(&s.data_dir, &ctx.run.id.to_string())
                .read_frozen()
                .map_err(failed)?;
            let mut feedback = vec![format!(
                "Only {:.0}% of the changed lines are executed by tests (target {:.0}%). Add unit tests that exercise these changed lines; do not change their behaviour:",
                cov.ratio() * 100.0,
                policy.min_changed_line_coverage * 100.0
            )];
            for (file, lines) in &cov.uncovered {
                let shown: Vec<String> = lines.iter().take(40).map(u32::to_string).collect();
                feedback.push(format!("- {file}: lines {}", shown.join(", ")));
            }
            added_tests += 1;
            let wt = open_worktree(s, ctx, &spec).await?;
            let outcome =
                agent_attempt(s, ctx, &spec, &wt, feedback, added_tests, StepKind::Test).await?;
            if !s.config.workers.keep_worktrees {
                wt.remove().await.map_err(failed)?;
            }
            if outcome.and_then(|o| o.commit).is_none() {
                break;
            }
            (visible, coverage, narrowed) = measure().await?;
        }

        // A spec that promises unchanged behaviour gets the promise checked:
        // changed functions are called with generated inputs, old and new.
        let (spec, _) = SpecDir::new(&s.data_dir, &ctx.run.id.to_string())
            .read_frozen()
            .map_err(failed)?;
        let promise = spec.requirements.iter().any(|r| {
            crate::equivalence::declares_refactor(&format!("{} {}", r.title_en, r.statement))
        });
        let equivalence = if promise {
            Some(
                crate::equivalence::check(
                    &repo,
                    &ctx.run.base_ref,
                    &branch,
                    &s.config.project,
                    s.sandbox.as_ref(),
                    &s.config.sandbox,
                    200,
                )
                .await
                .map_err(failed)?,
            )
        } else {
            None
        };
        let migrations = crate::migration_proof::check_change(
            &repo,
            &ctx.run.base_ref,
            &branch,
            &s.config.policy.migrations,
            s.sandbox.as_ref(),
            &s.config.sandbox,
        )
        .await
        .map_err(failed)?;
        let application = attestmr_analysis::project::is_application(&s.config.project, &repo);
        let api_breaks = attestmr_analysis::diff::file_versions(&repo, &ctx.run.base_ref, &branch)
            .map(|f| {
                attestmr_analysis::api_diff::relevant(
                    attestmr_analysis::api_diff::breaks(&f),
                    &repo,
                    &branch,
                    application,
                )
            })
            .unwrap_or_default();
        let breaking_requested = spec.requirements.iter().any(|r| {
            attestmr_analysis::api_diff::breaking_requested(&format!(
                "{} {}",
                r.title_en, r.statement
            ))
        });
        // An old client's call on the old and the new code, for each break of
        // an OpenAPI document, when the service can be started.
        let service_project = s.config.project.service_view();
        let api_proofs = if api_breaks.is_empty() || service_project.serve_command.is_none() {
            Vec::new()
        } else {
            let files = attestmr_analysis::diff::file_versions(&repo, &ctx.run.base_ref, &branch)
                .unwrap_or_default();
            let calls = crate::api_proof::old_calls(&api_breaks, &files);
            // Test credentials come from the environment and are registered
            // with the redactor before anything can print them.
            let headers: std::collections::BTreeMap<String, String> = s
                .config
                .policy
                .api
                .headers
                .iter()
                .filter_map(|(k, v)| {
                    let value = match v.strip_prefix("env:") {
                        Some(var) => std::env::var(var).ok()?,
                        None => v.clone(),
                    };
                    s.redactor.register(value.clone());
                    Some((k.clone(), value))
                })
                .collect();
            crate::api_proof::prove(
                &calls,
                &spec,
                &repo,
                &ctx.run.base_ref,
                &branch,
                &service_project,
                &headers,
                s.sandbox.as_ref(),
                &s.config.sandbox,
            )
            .await
            .map_err(failed)?
            .into_iter()
            .map(|mut p| {
                p.note = s.redactor.redact_str(&p.note);
                p
            })
            .collect()
        };
        let perf_policy = &s.config.policy.performance;
        let performance = if perf_policy.enabled {
            Some(
                crate::perf::measure_project(
                    &repo,
                    &ctx.run.base_ref,
                    &branch,
                    &s.config.project,
                    s.sandbox.as_ref(),
                    &s.config.sandbox,
                    &perf_policy.paths,
                )
                .await
                .map_err(failed)?,
            )
        } else {
            None
        };
        let summary = serde_json::json!({
            "performance": performance,
            "performance_blocks": perf_policy.block,
            "api_breaks": api_breaks,
            "api_proofs": api_proofs,
            "breaking_requested": breaking_requested,
            "migrations": migrations,
            "equivalence": equivalence,
            "branch": branch,
            "passed": visible.passed(),
            "tests_passed": visible.tests_passed(),
            "commands": visible.commands.iter().map(|c| serde_json::json!({"kind": c.kind, "command": c.command, "passed": c.passed, "exit": c.exit, "flaky": c.flaky})).collect::<Vec<_>>(),
            "changed_line_coverage": coverage.as_ref().map(|c| serde_json::json!({"ratio": c.ratio(), "covered": c.covered, "total": c.total, "uncovered": c.uncovered})),
            "coverage_error": visible.coverage_error,
            "add_tests_attempts": added_tests,
            "tests": if narrowed { "related" } else { "all" },
        });
        ctx.store
            .append_event(
                ctx.run.id,
                Some(StepKind::Test),
                "test.visible",
                &serde_json::to_value(&visible).map_err(failed)?,
            )
            .await?;
        Ok(StepOutcome::Completed(summary))
    }
}
