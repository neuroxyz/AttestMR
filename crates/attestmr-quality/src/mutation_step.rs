//! The `mutation` pipeline step: mutants on changed lines, tested once by the
//! visible tests and separately by the hidden acceptance tests.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use attestmr_analysis::diff::{changed_lines, ChangedLines};
use attestmr_core::config::Language;
use attestmr_core::{StepContext, StepError, StepHandler, StepKind, StepOutcome};
use attestmr_sandbox::{Limits, Network, SandboxSpec};
use attestmr_spec::hidden::{read_suite, workspace::write_tests, TestLanguage};
use attestmr_workers::step::CodeServices;

use crate::mutation::*;
use crate::step::{is_test_path, work_branch};
use crate::visible::clone_branch;

pub struct MutationStep(pub Arc<CodeServices>);

fn failed(e: impl std::fmt::Display) -> StepError {
    StepError::Failed(e.to_string())
}

/// Which test suite the mutants are run against.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Suite {
    Visible,
    Hidden,
}

struct Plan {
    tool: MutationTool,
    command: String,
}

fn test_command(language: Language, project_tests: &[String], suite: Suite) -> String {
    match (language, suite) {
        (Language::Python, Suite::Hidden) => {
            "python -m pytest .attestmr_hidden -q -p no:cacheprovider -x".into()
        }
        (_, Suite::Hidden) => {
            "./node_modules/.bin/vitest run --config .attestmr_hidden/vitest.config.mjs".into()
        }
        _ if !project_tests.is_empty() => project_tests.join(" && "),
        (Language::Python, _) => "python -m pytest -q -p no:cacheprovider -x".into(),
        _ => "npm test".into(),
    }
}

fn plan(
    language: Language,
    work: &Path,
    changed: &ChangedLines,
    tests: &str,
    timeout: u64,
    shard: Option<(usize, usize)>,
) -> Result<Option<Plan>, StepError> {
    Ok(match language {
        Language::Python => {
            let files: Vec<String> = changed
                .files
                .keys()
                .filter(|f| f.ends_with(".py") && !is_test_path(f))
                .cloned()
                .collect();
            if files.is_empty() {
                return Ok(None);
            }
            std::fs::write(
                work.join(".pg-cosmic.toml"),
                cosmic_ray_config(&files, tests, (timeout / 10).max(10)),
            )
            .map_err(failed)?;
            Some(Plan {
                tool: MutationTool::CosmicRay,
                command: cosmic_ray_command(".pg-cosmic.toml"),
            })
        }
        Language::Typescript | Language::Javascript => {
            stryker_command(changed, tests, |f| !is_test_path(f)).map(|command| Plan {
                tool: MutationTool::Stryker,
                command,
            })
        }
        Language::Rust => Some(Plan {
            tool: MutationTool::CargoMutants,
            command: cargo_mutants_command(".pg-diff.patch", (timeout / 10).max(20), shard),
        }),
        _ => None,
    })
}

fn read_report(tool: MutationTool, work: &Path) -> Vec<Mutant> {
    match tool {
        MutationTool::Stryker => std::fs::read_to_string(work.join(STRYKER_REPORT))
            .ok()
            .and_then(|j| parse_stryker(&j).ok())
            .unwrap_or_default(),
        MutationTool::CosmicRay => std::fs::read_to_string(work.join(COSMIC_REPORT))
            .map(|t| parse_cosmic_ray(&t))
            .unwrap_or_default(),
        MutationTool::CargoMutants => {
            let dir = work.join(CARGO_OUT).join("mutants.out");
            let files: BTreeMap<String, String> =
                ["caught.txt", "missed.txt", "timeout.txt", "unviable.txt"]
                    .iter()
                    .filter_map(|n| {
                        std::fs::read_to_string(dir.join(n))
                            .ok()
                            .map(|c| ((*n).to_owned(), c))
                    })
                    .collect();
            parse_cargo_mutants(&files)
        }
    }
}

fn summary(report: &MutationReport) -> serde_json::Value {
    let surviving: Vec<_> = report
        .surviving()
        .into_iter()
        .take(50)
        .map(|m| serde_json::json!({"file": m.file, "line": m.line, "mutation": m.description}))
        .collect();
    serde_json::json!({
        "tool": report.tool,
        "score": report.score().ratio(),
        "mutants": report.mutants.len(),
        "by_file": report.by_file().into_iter().map(|(f, s)| (f, s.ratio())).collect::<BTreeMap<_, _>>(),
        "surviving": surviving,
        "timed_out": report.timed_out,
    })
}

#[async_trait]
impl StepHandler for MutationStep {
    async fn run(&self, ctx: &StepContext) -> Result<StepOutcome, StepError> {
        let s = &self.0;
        let policy = &s.config.policy.mutation;
        let required_by_risk = ctx
            .run
            .step(StepKind::Risk)
            .and_then(|r| r.output.as_ref())
            .and_then(|o| o["mutation_required"].as_bool())
            .unwrap_or(false);
        if !policy.enabled && !required_by_risk {
            return Ok(StepOutcome::Skipped {
                reason: "mutation testing is not enabled and not required by risk routing".into(),
            });
        }
        let Some(language) = s.config.project.languages.first().copied() else {
            return Ok(StepOutcome::Skipped {
                reason: "no project language configured".into(),
            });
        };
        let repo = PathBuf::from(&ctx.run.repo);
        let branch = work_branch(ctx)?;
        let all = changed_lines(&repo, &ctx.run.base_ref, &branch).map_err(failed)?;
        let mut source = all.clone();
        source.files.retain(|f, _| !is_test_path(f));
        let (target, sampled) = sample(&source, policy.max_changed_lines);
        let shard = sampled
            .as_ref()
            .map(|_| (0, source.total().div_ceil(policy.max_changed_lines.max(1))));

        let suite = if matches!(language, Language::Rust) {
            None
        } else {
            let key = std::env::var(&s.config.policy.hidden_tests.seal_key_env).ok();
            read_suite(&s.data_dir, &ctx.run.id.to_string(), key.as_deref()).map_err(failed)?
        };
        let image = s
            .config
            .sandbox
            .images
            .get(&language)
            .cloned()
            .ok_or_else(|| failed(format!("no sandbox image for {language:?}")))?;

        let mut results = BTreeMap::new();
        for which in [Suite::Visible, Suite::Hidden] {
            if which == Suite::Hidden && suite.is_none() {
                continue;
            }
            let tmp = tempfile::tempdir().map_err(failed)?;
            let work = tmp.path().join("work");
            clone_branch(&repo, &branch, &work).await.map_err(failed)?;
            if let (Suite::Hidden, Some(hidden)) = (which, &suite) {
                let lang = if hidden.language == TestLanguage::Python {
                    TestLanguage::Python
                } else {
                    TestLanguage::TypeScript
                };
                write_tests(&work, lang, &hidden.tests.iter().collect::<Vec<_>>())
                    .map_err(failed)?;
            }
            if language == Language::Rust {
                let diff = attestmr_analysis::diff::raw_diff(&repo, &ctx.run.base_ref, &branch)
                    .map_err(failed)?;
                std::fs::write(work.join(".pg-diff.patch"), diff).map_err(failed)?;
            }
            let tests = test_command(language, &s.config.project.test_commands, which);
            let Some(p) = plan(language, &work, &target, &tests, policy.timeout_secs, shard)?
            else {
                return Ok(StepOutcome::Skipped {
                    reason: "no changed source lines to mutate".into(),
                });
            };
            let out = s
                .sandbox
                .run(&SandboxSpec {
                    image: image.clone(),
                    command: vec!["sh".into(), "-c".into(), p.command.clone()],
                    workdir: work.clone(),
                    env: [(
                        "PYTHONPATH".to_owned(),
                        "/work/.pg-deps:/work:/work/src".to_owned(),
                    )]
                    .into(),
                    network: Network::Off,
                    limits: Limits {
                        timeout: Duration::from_secs(policy.timeout_secs),
                        ..Limits::from_config(&s.config.sandbox)
                    },
                    output_limit: s.config.sandbox.output_limit_bytes,
                    mounts: vec![],
                })
                .await
                .map_err(failed)?;
            let mut report = MutationReport {
                tool: p.tool,
                mutants: read_report(p.tool, &work),
                sampled: sampled.clone(),
                timed_out: out.timed_out,
            };
            if p.tool == MutationTool::CosmicRay {
                report.restrict_to(&target);
            }
            results.insert(
                if which == Suite::Visible {
                    "visible"
                } else {
                    "hidden"
                },
                summary(&report),
            );
        }
        let payload = serde_json::json!({
            "visible": results.get("visible"),
            "hidden": results.get("hidden"),
            "sampled": sampled,
        });
        ctx.store
            .append_event(
                ctx.run.id,
                Some(StepKind::Mutation),
                "mutation.report",
                &payload,
            )
            .await?;
        Ok(StepOutcome::Completed(payload))
    }
}
