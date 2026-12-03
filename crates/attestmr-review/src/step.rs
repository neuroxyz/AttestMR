//! The `review` pipeline step: blind review, proof verification, debate, and
//! a bounded fix loop for proven findings.

use std::path::PathBuf;
use std::sync::Arc;

use async_trait::async_trait;
use attestmr_analysis::diff::{changed_lines, raw_diff};
use attestmr_core::{Role, StepContext, StepError, StepHandler, StepKind, StepOutcome};
use attestmr_llm::MeteredProvider;
use attestmr_quality::cheat_step::CheatCheckStep;
use attestmr_security::step::{SecurityServices, SecurityStep};
use attestmr_spec::hidden::conventions;
use attestmr_spec::hidden::{read_suite, run_against_branch, TestLanguage};
use attestmr_spec::SpecDir;
use attestmr_workers::step::{agent_attempt, open_worktree, CodeServices};

use crate::debate::{debate, tally, Reviewers, Tier, TieredFinding};
use crate::inputs::{check_reviewer_independence, packed_context, ReviewInput};
use crate::model::Proof;
use crate::verify::{counterexample_test, SandboxRunner};

pub struct ReviewServices {
    pub code: Arc<CodeServices>,
    pub security: Arc<SecurityServices>,
}

pub struct ReviewStep(pub Arc<ReviewServices>);

fn failed(e: impl std::fmt::Display) -> StepError {
    StepError::Failed(e.to_string())
}

/// The test a PROVEN finding gives the coder, which must pass after the fix.
fn proof_test(proof: &Proof, language: TestLanguage) -> Option<String> {
    match proof {
        Proof::FailingTest { code, .. }
        | Proof::ScannerRef {
            exploit_test: Some(code),
            ..
        } => Some(code.clone()),
        Proof::Counterexample {
            function,
            input,
            expected,
            ..
        } => Some(counterexample_test(language, function, input, expected)),
        _ => None,
    }
}

fn fix_feedback(proven: &[&TieredFinding], language: TestLanguage) -> Vec<String> {
    let mut out = vec!["Reviewers proved these defects. Fix the code so each proof passes; do not change the proofs:".to_owned()];
    for f in proven {
        let lead = &f.members[0].finding;
        out.push(format!(
            "\n### {} — {}:{}\n{}\nExpected: {}",
            f.id, lead.location.file, lead.location.start_line, lead.claim, lead.expected_behaviour
        ));
        match f.proof.as_ref() {
            Some(Proof::ReproScript {
                command,
                files,
                expected_signal,
            }) => {
                out.push(format!(
                    "Reproduction: `{command}` currently shows {expected_signal:?}."
                ));
                for file in files {
                    out.push(format!("{}:\n```\n{}\n```", file.path, file.content));
                }
            }
            Some(p) => {
                if let Some(code) = proof_test(p, language) {
                    out.push(format!("Failing test:\n```\n{code}\n```"));
                }
            }
            None => {}
        }
    }
    out
}

/// Whether the second reviewer and the judge take part, from the risk route.
pub fn review_depth(route: Option<&serde_json::Value>) -> (bool, bool) {
    match route {
        Some(r) => (
            r["reviewers"].as_u64().unwrap_or(2) >= 2,
            r["judge"].as_bool().unwrap_or(false),
        ),
        None => (true, true),
    }
}

/// Every reviewer and judge call is charged to the run's review budget.
fn meter<'a>(
    p: &'a Arc<dyn attestmr_llm::LlmProvider>,
    providers: &attestmr_llm::Providers,
    ctx: &StepContext,
) -> MeteredProvider<'a> {
    MeteredProvider::new(
        p.as_ref(),
        providers.pricing(p.model()),
        ctx.ledger.clone(),
        StepKind::Review,
    )
}

/// Latest output of an earlier gate step, re-run after a fix.
fn prior(ctx: &StepContext, kind: StepKind) -> serde_json::Value {
    ctx.run
        .step(kind)
        .and_then(|s| s.output.clone())
        .unwrap_or(serde_json::Value::Null)
}

#[async_trait]
impl StepHandler for ReviewStep {
    async fn run(&self, ctx: &StepContext) -> Result<StepOutcome, StepError> {
        let s = &self.0;
        let config = &s.code.config;
        check_reviewer_independence(config).map_err(StepError::Failed)?;
        let providers = &s.security.providers;
        // Risk routing decides review depth; without a risk step, use everything configured.
        let route = ctx
            .run
            .step(StepKind::Risk)
            .and_then(|st| st.output.clone());
        let (want_b, want_judge) = review_depth(route.as_ref());
        // A single-reviewer medium-risk route uses whichever reviewer has
        // proven more precise on this repository.
        let lead_role = match route.as_ref().and_then(|r| r["route"].as_str()) {
            Some("medium") if !want_b && config.policy.learn.enabled => {
                let policy =
                    attestmr_learn::current_policy(&ctx.store, &ctx.run.repo, &config.policy.learn)
                        .await
                        .unwrap_or_default();
                if policy.preferred_reviewer.as_deref() == Some("reviewer_b")
                    && providers.for_role(Role::ReviewerB).is_ok()
                {
                    Role::ReviewerB
                } else {
                    Role::ReviewerA
                }
            }
            _ => Role::ReviewerA,
        };
        let a = providers.for_role(lead_role)?;
        let b = if want_b {
            providers.for_role(Role::ReviewerB).ok()
        } else {
            None
        };
        let judge = if want_judge {
            providers.for_role(Role::Judge).ok()
        } else {
            None
        };
        let (ma, mb, mj) = (
            meter(&a, providers, ctx),
            b.as_ref().map(|p| meter(p, providers, ctx)),
            judge.as_ref().map(|p| meter(p, providers, ctx)),
        );
        let reviewers = Reviewers {
            a: &ma,
            b: mb.as_ref().map(|m| m as &dyn attestmr_llm::LlmProvider),
            judge: mj.as_ref().map(|m| m as &dyn attestmr_llm::LlmProvider),
        };

        let repo = PathBuf::from(&ctx.run.repo);
        let branch = prior(ctx, StepKind::Code)["branch"]
            .as_str()
            .map(String::from)
            .ok_or_else(|| failed("the code step recorded no work branch"))?;
        let (spec, _) = SpecDir::new(&s.code.data_dir, &ctx.run.id.to_string())
            .read_frozen()
            .map_err(failed)?;
        let policy = &config.policy.review;
        let mut cheat = prior(ctx, StepKind::CheatCheck);
        let mut security = prior(ctx, StepKind::Security);
        let mut hidden_after_fix = None;
        let mut rounds = Vec::new();
        let mut tiers: Vec<TieredFinding> = Vec::new();
        let mut history = Vec::new();
        let mut neutralized = 0usize;
        let mut privacy: Vec<attestmr_analysis::privacy::PiiFlow> = Vec::new();
        let mut diff_hashes = std::collections::BTreeMap::new();
        let mut reused_findings = 0usize;
        let mut parts_reviewed = 1usize;
        let mut not_reviewed: std::collections::BTreeMap<String, String> = Default::default();
        for round in 0..=policy.max_fix_loops {
            let tmp = tempfile::tempdir().map_err(failed)?;
            let (base_dir, head_dir, _) = attestmr_security::scanners::checkouts(
                &repo,
                &ctx.run.base_ref,
                &branch,
                tmp.path(),
            )
            .await
            .map_err(failed)?;
            let changed = changed_lines(&repo, &ctx.run.base_ref, &branch).map_err(failed)?;
            let map: attestmr_analysis::codemap::CodeMap = ctx
                .run
                .step(StepKind::Risk)
                .and_then(|st| st.output.as_ref().map(|o| o["impact"].clone()))
                .and_then(|v| serde_json::from_value(v).ok())
                .unwrap_or_else(|| {
                    attestmr_analysis::codemap::build(&repo, &ctx.run.base_ref, &branch, &changed)
                });
            let (context, mut visible_tests) =
                packed_context(&head_dir, &changed, &map, policy.context_budget_chars);
            for file in changed.files.keys().filter(|f| f.contains("test")) {
                if let Ok(t) = std::fs::read_to_string(head_dir.join(file)) {
                    visible_tests.push_str(&format!("\n# {file}\n{t}"));
                }
            }
            let risk = ctx
                .run
                .step(StepKind::Risk)
                .and_then(|st| st.output.clone())
                .unwrap_or_default();
            // With the mutation step's verdict on each, when it ran.
            let rule_changes = ctx
                .run
                .step(StepKind::Mutation)
                .and_then(|st| st.output.clone())
                .map(|o| o["rules"]["changes"].clone())
                .filter(|v| v.is_array())
                .unwrap_or_else(|| risk["blind_spots"]["rule_changes"].clone());
            let symbols: Vec<String> =
                serde_json::from_value(risk["changed_symbols"].clone()).unwrap_or_default();
            let files: Vec<String> = changed.files.keys().cloned().collect();
            let notes = history_notes(
                config,
                &s.code.redactor,
                &s.code.data_dir,
                &repo,
                &symbols,
                &files,
            )
            .await;
            history = notes.clone();
            // Leads for the reviewers to prove: personal data reaching logs,
            // analytics, outgoing requests or caches.
            privacy = attestmr_analysis::diff::file_versions(&repo, &ctx.run.base_ref, &branch)
                .map(|f| attestmr_analysis::privacy::flows(&f))
                .unwrap_or_default();
            // Text in the change that talks to the reviewer is replaced before
            // any reviewer sees it; the cheat_check step reports the original.
            use attestmr_analysis::cheating::rules_manipulation::neutralize;
            let full = raw_diff(&repo, &ctx.run.base_ref, &branch).map_err(failed)?;
            // Lock files, vendored and generated code take the reviewers'
            // attention from the code people wrote.
            let extra = attestmr_analysis::generated::globs(&policy.ignore).map_err(failed)?;
            not_reviewed = changed
                .files
                .keys()
                .chain(changed.deleted.iter())
                .filter_map(|f| {
                    let head = std::fs::read_to_string(head_dir.join(f)).ok();
                    attestmr_analysis::generated::skipped(f, head.as_deref(), Some(&extra))
                        .map(|why| (f.clone(), why.to_owned()))
                })
                .collect();
            let full = if not_reviewed.is_empty() {
                full
            } else {
                let keep: std::collections::BTreeSet<String> = changed
                    .files
                    .keys()
                    .chain(changed.deleted.iter())
                    .filter(|f| !not_reviewed.contains_key(*f))
                    .cloned()
                    .collect();
                crate::incremental::only(&full, &keep)
            };
            diff_hashes = crate::incremental::hashes(&full, &{
                // The run id is part of the spec; only its content matters here.
                let mut same = spec.clone();
                same.run_id.clear();
                same.hash()
            });
            // After a push, only files whose change differs from the last
            // review of this branch are reviewed again.
            let mut reused = Vec::new();
            let mut to_review: Option<std::collections::BTreeSet<String>> = None;
            if round == 0 && policy.incremental {
                if let Some((hashes, findings)) = last_review(ctx, &branch).await {
                    let p = crate::incremental::plan(&hashes, &findings, &diff_hashes);
                    reused = p.reused;
                    to_review = Some(p.review);
                }
            }
            reused_findings = reused.len();
            let full = match &to_review {
                Some(files) => crate::incremental::only(&full, files),
                None => full,
            };
            let (diff, n_diff) = neutralize(&full);
            let (context, n_context) = neutralize(&context);
            let (visible_tests, n_tests) = neutralize(&visible_tests);
            neutralized = neutralized.max(n_diff + n_context + n_tests);
            let input = ReviewInput {
                spec: spec.clone(),
                diff,
                context,
                visible_tests,
                prior_findings: serde_json::json!({ "cheating": cheat["findings"], "security": security["findings"], "packages": security["packages"], "personal_data_flows": privacy, "blind_spots": risk["blind_spots"], "rule_changes": rule_changes }).to_string(),
                history_notes: serde_json::to_string(&notes).unwrap_or_default(),
                conventions: attestmr_learn::conventions::ConventionStore::new(&s.code.data_dir, &repo)
                    .active()
                    .unwrap_or_default(),
                proof_guidance: crate::native_proof::NativeSet::for_project(&config.project, &config.sandbox)
                    .ok()
                    .flatten()
                    .and_then(|n| n.guidance()),
                repository_map: {
                    let paths = attestmr_analysis::diff::paths_at(&repo, &branch).unwrap_or_default();
                    let (map, _) = neutralize(&attestmr_analysis::blindspots::repository_map(&paths, &files, 6000));
                    map
                },
            };
            let language = conventions::detect(&head_dir, &config.project.languages)
                .map(|c| c.language)
                .unwrap_or(TestLanguage::Python);
            // Outside Python and TypeScript, proofs are tests in the project's
            // own framework, built with its own toolchain and services; in a
            // monorepo, with the toolchain of the component holding the test.
            let native =
                crate::native_proof::NativeSet::for_project(&config.project, &config.sandbox)
                    .map_err(failed)?;
            let runner = SandboxRunner {
                sandbox: s.code.sandbox.as_ref(),
                config: &config.sandbox,
                language,
                head: head_dir.clone(),
                base: base_dir.clone(),
                native: native.as_ref(),
            };
            if to_review.as_ref().is_some_and(|f| f.is_empty()) {
                // Nothing changed since the last review: its findings stand.
                tiers = reused;
            } else {
                // A large change is reviewed in parts (one per component or
                // top-level folder), so each fits the reviewers' attention.
                let group_of = |f: &str| -> String {
                    config
                        .project
                        .components
                        .iter()
                        .filter(|c| c.contains(f))
                        .max_by_key(|c| c.path.len())
                        .map(|c| c.name.clone())
                        .unwrap_or_else(|| f.split('/').next().unwrap_or("").to_owned())
                };
                let parts =
                    crate::incremental::chunks(&input.diff, policy.max_diff_chars, &group_of);
                parts_reviewed = parts.len();
                tiers = Vec::new();
                for part in parts {
                    let part_input = ReviewInput {
                        diff: part,
                        ..input.clone()
                    };
                    let mut found =
                        debate(&part_input, &reviewers, &runner, policy.proof_runs).await?;
                    crate::incremental::renumber(&mut found, &tiers);
                    tiers.extend(found);
                }
                crate::incremental::renumber_new(&mut tiers, &reused);
                tiers.extend(reused);
            }
            if round == 0
                && to_review.as_ref().is_none_or(|f| !f.is_empty())
                && crate::canary::chosen(&ctx.run.id.to_string(), policy.canary_rate)
            {
                run_canary(
                    ctx,
                    &repo,
                    &branch,
                    &head_dir,
                    &changed,
                    &input,
                    &reviewers,
                    &runner,
                    policy.proof_runs,
                )
                .await?;
            }
            ctx.store
                .append_event(
                    ctx.run.id,
                    Some(StepKind::Review),
                    "review.round",
                    &serde_json::json!({ "round": round, "findings": tiers }),
                )
                .await?;
            rounds.push(tally(&tiers));

            let proven: Vec<&TieredFinding> = tiers.iter().filter(|t| t.blocking).collect();
            if proven.is_empty() || round == policy.max_fix_loops {
                break;
            }

            // Fix loop: proven findings go back to the coder as failing tests.
            let wt = open_worktree(&s.code, ctx, &spec).await?;
            let outcome = agent_attempt(
                &s.code,
                ctx,
                &spec,
                &wt,
                fix_feedback(&proven, language),
                round + 1,
                StepKind::Review,
            )
            .await?;
            if !config.workers.keep_worktrees {
                wt.remove().await.map_err(failed)?;
            }
            if outcome.and_then(|o| o.commit).is_none() {
                break;
            }
            // Re-check everything the fix could have broken before reviewing again.
            let key = std::env::var(&config.policy.hidden_tests.seal_key_env).ok();
            if let Some(suite) =
                read_suite(&s.code.data_dir, &ctx.run.id.to_string(), key.as_deref())
                    .map_err(failed)?
            {
                let run = run_against_branch(
                    &suite,
                    &spec,
                    &repo,
                    &branch,
                    &config.project.service_view(),
                    s.code.sandbox.as_ref(),
                    &config.sandbox,
                )
                .await
                .map_err(failed)?;
                hidden_after_fix = Some(
                    serde_json::json!({ "all_passed": run.all_passed(), "failing": run.criteria.iter().filter(|c| c.tests > 0 && !c.passed).map(|c| (c.requirement.clone(), c.criterion)).collect::<Vec<_>>() }),
                );
            }
            if ctx.run.step(StepKind::CheatCheck).is_some() {
                if let StepOutcome::Completed(v) = CheatCheckStep(s.code.clone()).run(ctx).await? {
                    cheat = v;
                }
            }
            if ctx.run.step(StepKind::Security).is_some() {
                if let StepOutcome::Completed(v) = SecurityStep(s.security.clone()).run(ctx).await?
                {
                    security = v;
                }
            }
        }

        let mut regression_commit = None;
        if policy.add_regression_tests {
            let language = config
                .project
                .languages
                .first()
                .map(|l| {
                    if matches!(l, attestmr_core::config::Language::Python) {
                        TestLanguage::Python
                    } else {
                        TestLanguage::TypeScript
                    }
                })
                .unwrap_or(TestLanguage::Python);
            let tests: Vec<(String, String)> = tiers
                .iter()
                .filter(|t| t.tier == Tier::Proven)
                .filter_map(|t| {
                    t.proof
                        .as_ref()
                        .and_then(|p| proof_test(p, language))
                        .map(|c| (t.id.to_lowercase(), c))
                })
                .collect();
            if !tests.is_empty() {
                let wt = open_worktree(&s.code, ctx, &spec).await?;
                for (id, code) in &tests {
                    let name = match language {
                        TestLanguage::Python | TestLanguage::Native => {
                            format!("tests/regression/test_review_{id}.py")
                        }
                        TestLanguage::TypeScript => format!("tests/regression/review_{id}.test.ts"),
                    };
                    let p = wt.path.join(&name);
                    std::fs::create_dir_all(p.parent().unwrap_or(&wt.path)).map_err(failed)?;
                    std::fs::write(p, code).map_err(failed)?;
                }
                let ids: Vec<&str> = tests.iter().map(|(id, _)| id.as_str()).collect();
                let msg = format!(
                    "test: add regression tests from review findings\n\nFindings: {}\n",
                    ids.join(", ")
                );
                regression_commit = wt
                    .commit(&msg, &config.workers.bot_name, &config.workers.bot_email)
                    .await
                    .map_err(failed)?;
                if !config.workers.keep_worktrees {
                    wt.remove().await.map_err(failed)?;
                }
            }
        }

        let blocking = tiers.iter().any(|t| t.blocking);
        Ok(StepOutcome::Completed(serde_json::json!({
            "rounds": rounds.len(),
            "tally_per_round": rounds,
            "findings": tiers,
            "blocking": blocking,
            "hidden_after_fix": hidden_after_fix,
            "regression_commit": regression_commit,
            "related_incidents": history,
            "neutralized_lines": neutralized,
            "personal_data_flows": privacy,
            "branch": branch,
            "diff_hashes": diff_hashes,
            "reused_findings": reused_findings,
            "parts_reviewed": parts_reviewed,
            "not_reviewed": not_reviewed,
        })))
    }
}

/// Diff hashes and findings of the latest completed review of `branch` in
/// the same repository against the same base.
async fn last_review(
    ctx: &StepContext,
    branch: &str,
) -> Option<(
    std::collections::BTreeMap<String, String>,
    Vec<TieredFinding>,
)> {
    for (id, _, _) in ctx.store.list_runs(200).await.ok()? {
        if id == ctx.run.id {
            continue;
        }
        let Ok(run) = ctx.store.load_run(id).await else {
            continue;
        };
        if run.repo != ctx.run.repo || run.base_ref != ctx.run.base_ref {
            continue;
        }
        let Some(out) = run.step(StepKind::Review).and_then(|s| s.output.as_ref()) else {
            continue;
        };
        if out["branch"].as_str() != Some(branch) {
            continue;
        }
        let hashes = serde_json::from_value(out["diff_hashes"].clone()).ok()?;
        let findings = serde_json::from_value(out["findings"].clone()).ok()?;
        return Some((hashes, findings));
    }
    None
}

/// Plants a known bug in a copy of the change, reviews the copy the same way,
/// and records whether the reviewers found it. Nothing is posted; the
/// scratch checkout is restored before anything else uses it.
#[allow(clippy::too_many_arguments)]
async fn run_canary(
    ctx: &StepContext,
    repo: &std::path::Path,
    branch: &str,
    head_dir: &std::path::Path,
    changed: &attestmr_analysis::diff::ChangedLines,
    input: &ReviewInput,
    reviewers: &Reviewers<'_>,
    runner: &SandboxRunner<'_>,
    proof_runs: u32,
) -> Result<(), StepError> {
    use crate::canary::{canary_commit, caught_by, plant, CanaryResult, CANARY_EVENT};
    let seed = ctx
        .run
        .id
        .to_string()
        .bytes()
        .fold(7u64, |h, b| h.wrapping_mul(31).wrapping_add(u64::from(b)));
    let Some(p) = plant(head_dir, changed, seed) else {
        return Ok(());
    };
    let Some(sha) = canary_commit(repo, branch, &p) else {
        return Ok(());
    };
    let diff = raw_diff(repo, &ctx.run.base_ref, &sha).map_err(failed)?;
    let (diff, _) = attestmr_analysis::cheating::rules_manipulation::neutralize(&diff);
    let path = head_dir.join(&p.file);
    let original = std::fs::read_to_string(&path).map_err(failed)?;
    std::fs::write(&path, &p.mutated).map_err(failed)?;
    let canary_input = ReviewInput {
        diff,
        ..input.clone()
    };
    let result = debate(&canary_input, reviewers, runner, proof_runs).await;
    std::fs::write(&path, original).map_err(failed)?;
    let tiers = result?;
    let tier = caught_by(&p, &tiers);
    let r = CanaryResult {
        defect: p.defect,
        file: p.file,
        lines: p.lines,
        caught: tier.is_some(),
        tier,
    };
    ctx.store
        .append_event(
            ctx.run.id,
            Some(StepKind::Review),
            CANARY_EVENT,
            &serde_json::to_value(&r).map_err(failed)?,
        )
        .await?;
    Ok(())
}

/// Incident notes for a change: keyword matches, fused with semantic ones
/// when embeddings are configured and indexed. Memory is advisory, so any
/// failure here only means fewer notes.
async fn history_notes(
    config: &attestmr_core::Config,
    redactor: &attestmr_core::Redactor,
    data_dir: &std::path::Path,
    repo: &std::path::Path,
    symbols: &[String],
    files: &[String],
) -> Vec<attestmr_analysis::memory::HistoryNote> {
    use attestmr_analysis::memory::{change_query, Memory};
    let dir = Memory::dir(data_dir, repo);
    let Ok(memory) = Memory::open(&dir) else {
        return Vec::new();
    };
    let limit = config.memory.max_notes;
    let embedder = match attestmr_llm::embed::from_config(config, redactor) {
        Ok(e) => e,
        Err(e) => {
            tracing::warn!("embeddings unavailable, using keyword search only: {e}");
            None
        }
    };
    let mut query_vec = None;
    let mut vectors = None;
    if let Some(embedder) = embedder {
        if let Some(v) = Memory::load_vectors(&dir, embedder.model()) {
            match embedder.embed(&[change_query(symbols, files)]).await {
                Ok(mut q) if !q.is_empty() => {
                    query_vec = Some(q.remove(0));
                    vectors = Some(v);
                }
                Ok(_) => {}
                Err(e) => {
                    tracing::warn!("embedding the change failed, using keyword search only: {e}")
                }
            }
        }
    }
    let semantic = vectors.as_ref().zip(query_vec.as_deref());
    memory
        .hybrid_notes(symbols, files, limit, semantic)
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn depth_follows_the_route() {
        assert_eq!(
            review_depth(Some(&serde_json::json!({"reviewers": 1, "judge": false}))),
            (false, false)
        );
        assert_eq!(
            review_depth(Some(&serde_json::json!({"reviewers": 2, "judge": true}))),
            (true, true)
        );
        assert_eq!(review_depth(None), (true, true));
    }
}
