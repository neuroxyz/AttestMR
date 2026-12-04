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
        MutationTool::Builtin => Vec::new(),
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

/// The built-in mutator: install and build once, check the tests pass
/// unmutated, then run them once per mutant with the network off (or on a
/// private network with the project's services).
#[allow(clippy::too_many_arguments)]
async fn builtin(
    s: &CodeServices,
    project: &attestmr_core::config::ProjectConfig,
    services: &[attestmr_sandbox::ServiceSpec],
    language: Language,
    image: &str,
    work: &Path,
    target: &ChangedLines,
    sampled: Option<String>,
    timeout_secs: u64,
    given: Option<Vec<crate::builtin_mutation::Candidate>>,
) -> Result<serde_json::Value, StepError> {
    use crate::builtin_mutation::{candidates, mutant, MAX_MUTANTS};
    if project.test_commands.is_empty() {
        return Ok(
            serde_json::json!({"tool": MutationTool::Builtin, "error": "no test_commands configured"}),
        );
    }
    let env = crate::visible::sandbox_env(project);
    let run = |cmd: String, network: Network| {
        let spec = SandboxSpec {
            image: image.to_owned(),
            command: vec!["sh".into(), "-c".into(), cmd],
            workdir: work.to_path_buf(),
            env: env.clone(),
            docker: crate::visible::test_docker(project, &network),
            network,
            limits: Limits::from_config(&s.config.sandbox),
            output_limit: s.config.sandbox.output_limit_bytes,
            mounts: vec![],
        };
        let sandbox = s.sandbox.clone();
        async move { sandbox.run(&spec).await }
    };
    let prep = project
        .install_commands
        .iter()
        .map(|c| {
            (
                c.clone(),
                Network::Registries(s.config.sandbox.registries.clone()),
            )
        })
        .chain(
            project
                .build_commands
                .iter()
                .map(|c| (c.clone(), Network::Off)),
        );
    for (cmd, network) in prep {
        if !run(cmd.clone(), network).await.map_err(failed)?.success() {
            return Ok(
                serde_json::json!({"tool": MutationTool::Builtin, "error": format!("`{cmd}` failed before mutating")}),
            );
        }
    }
    // A large suite run once per mutant would not finish; the tests that
    // name the changed code are the ones expected to catch a mutant.
    let changed_files: Vec<String> = target.files.keys().cloned().collect();
    let related = s.config.policy.mutation.scope == attestmr_core::config::MutationScope::Related;
    let mut narrowed = false;
    let tests = project
        .test_commands
        .iter()
        .map(|c| {
            match related
                .then(|| {
                    crate::related_tests::narrow_command(c, work, &changed_files, &is_test_path)
                })
                .flatten()
            {
                Some(n) => {
                    narrowed = true;
                    n
                }
                None => c.clone(),
            }
        })
        .collect::<Vec<_>>()
        .join(" && ");
    if !run(
        tests.clone(),
        crate::visible::test_network(services, project.shared_localhost),
    )
    .await
    .map_err(failed)?
    .success()
    {
        return Ok(
            serde_json::json!({"tool": MutationTool::Builtin, "error": "the tests fail without any mutation"}),
        );
    }
    let chosen = match given {
        Some(given) => given,
        None => {
            // Spread the cap over the files, so one large file does not take it all.
            let mut per_file: Vec<Vec<crate::builtin_mutation::Candidate>> = target
                .files
                .iter()
                .filter_map(|(f, lines)| {
                    std::fs::read_to_string(work.join(f))
                        .ok()
                        .map(|c| candidates(f, &c, lines))
                })
                .collect();
            let mut chosen = Vec::new();
            while chosen.len() < MAX_MUTANTS && per_file.iter().any(|v| !v.is_empty()) {
                for v in per_file.iter_mut() {
                    if !v.is_empty() && chosen.len() < MAX_MUTANTS {
                        chosen.push(v.remove(0));
                    }
                }
            }
            chosen
        }
    };
    let test_net = crate::visible::test_network(services, project.shared_localhost);
    let runner = Arc::new(Runner {
        sandbox: s.sandbox.clone(),
        image: image.to_owned(),
        env: env.clone(),
        docker: crate::visible::test_docker(project, &test_net),
        network: test_net,
        limits: Limits::from_config(&s.config.sandbox),
        output_limit: s.config.sandbox.output_limit_bytes,
    });
    let parallel = s
        .config
        .policy
        .mutation
        .parallel
        .clamp(1, chosen.len().max(1));
    let copies = copies_of(work, parallel - 1).await;
    let dirs: Vec<PathBuf> = std::iter::once(work.to_path_buf())
        .chain(copies.iter().cloned())
        .collect();
    let shared = Arc::new(Shared {
        queue: std::sync::Mutex::new((0..chosen.len()).collect()),
        own_ok: tokio::sync::Mutex::new(BTreeMap::new()),
        started: std::time::Instant::now(),
        timeout_secs,
        tests: tests.clone(),
        language,
        chosen: chosen.clone(),
    });
    let mut set = tokio::task::JoinSet::new();
    for dir in dirs {
        let (runner, shared) = (runner.clone(), shared.clone());
        set.spawn(async move { check_mutants(&runner, &shared, &dir).await });
    }
    let mut done: BTreeMap<usize, (MutantStatus, u64)> = BTreeMap::new();
    let mut timed_out = false;
    let mut first_error = None;
    while let Some(joined) = set.join_next().await {
        match joined {
            Ok(Ok((results, stopped))) => {
                done.extend(results);
                timed_out |= stopped;
            }
            Ok(Err(e)) => first_error = first_error.or(Some(e)),
            Err(e) => first_error = first_error.or(Some(e.to_string())),
        }
    }
    for c in &copies {
        let _ = std::fs::remove_dir_all(c);
    }
    if let Some(e) = first_error {
        return Err(failed(e));
    }
    let mutants: Vec<Mutant> = done
        .iter()
        .map(|(&i, (status, _))| mutant(&chosen[i], *status))
        .collect();
    let seconds: Vec<Option<u64>> = (0..chosen.len())
        .map(|i| done.get(&i).map(|d| d.1))
        .collect();
    // Aligned with the candidates; null for one the time box did not reach.
    let statuses: Vec<Option<MutantStatus>> = (0..chosen.len())
        .map(|i| done.get(&i).map(|d| d.0))
        .collect();
    let report = MutationReport {
        tool: MutationTool::Builtin,
        mutants,
        sampled,
        timed_out,
    };
    let mut out = summary(&report);
    // Survivors mean "the related tests missed it" when the suite was narrowed.
    out["tests"] = serde_json::json!(if narrowed { "related" } else { "all" });
    out["seconds"] = serde_json::json!(seconds);
    out["statuses"] = serde_json::json!(statuses);
    out["parallel"] = serde_json::json!(parallel.min(copies.len() + 1));
    Ok(out)
}

/// What every parallel check needs to run a test command in its own checkout.
struct Runner {
    sandbox: Arc<dyn attestmr_sandbox::Sandbox>,
    image: String,
    env: BTreeMap<String, String>,
    docker: Option<attestmr_sandbox::docker_proxy::DockerAccess>,
    network: Network,
    limits: Limits,
    output_limit: usize,
}

impl Runner {
    async fn run(
        &self,
        dir: &Path,
        cmd: &str,
    ) -> Result<attestmr_sandbox::Output, attestmr_sandbox::SandboxError> {
        self.sandbox
            .run(&SandboxSpec {
                image: self.image.clone(),
                command: vec!["sh".into(), "-c".into(), cmd.to_owned()],
                workdir: dir.to_path_buf(),
                env: self.env.clone(),
                docker: self.docker.clone(),
                network: self.network.clone(),
                limits: self.limits.clone(),
                output_limit: self.output_limit,
                mounts: vec![],
            })
            .await
    }
}

/// The work list the parallel checks take candidates from.
struct Shared {
    queue: std::sync::Mutex<std::collections::VecDeque<usize>>,
    /// Whether a candidate's own test command passes on the unchanged code.
    own_ok: tokio::sync::Mutex<BTreeMap<String, bool>>,
    started: std::time::Instant,
    timeout_secs: u64,
    tests: String,
    language: Language,
    chosen: Vec<crate::builtin_mutation::Candidate>,
}

/// Copies of the checkout, installed dependencies included, so mutants can
/// be tested at once without seeing each other's edits. Fewer when a copy
/// fails (a full disk, unreadable files); the checks then share fewer copies.
async fn copies_of(work: &Path, n: usize) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for i in 1..=n {
        let name = format!(
            "{}-p{i}",
            work.file_name()
                .map_or("work".into(), |f| f.to_string_lossy())
        );
        let dst = work.with_file_name(name);
        let ok = tokio::process::Command::new("cp")
            .arg("-a")
            .arg(work)
            .arg(&dst)
            .status()
            .await
            .is_ok_and(|s| s.success());
        if !ok {
            let _ = std::fs::remove_dir_all(&dst);
            break;
        }
        out.push(dst);
    }
    out
}

/// Takes candidates until none is left or the time box is spent. Returns
/// each candidate's status and seconds, and whether the time box stopped it.
async fn check_mutants(
    runner: &Runner,
    shared: &Shared,
    dir: &Path,
) -> Result<(Vec<(usize, (MutantStatus, u64))>, bool), String> {
    let mut results = Vec::new();
    loop {
        let next = shared
            .queue
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .pop_front();
        let Some(i) = next else {
            return Ok((results, false));
        };
        if shared.started.elapsed().as_secs() > shared.timeout_secs {
            return Ok((results, true));
        }
        let c = &shared.chosen[i];
        let one = std::time::Instant::now();
        let own = c.tests.as_ref().filter(|t| **t != shared.tests);
        let path = dir.join(&c.file);
        let original = std::fs::read_to_string(&path).map_err(|e| e.to_string())?;
        let try_with = |cmd: String| {
            let (path, original) = (path.clone(), original.clone());
            async move {
                std::fs::write(&path, &c.mutated).map_err(|e| e.to_string())?;
                let out = runner.run(dir, &cmd).await;
                std::fs::write(&path, &original).map_err(|e| e.to_string())?;
                out.map_err(|e| e.to_string())
            }
        };
        let mut out = try_with(own.cloned().unwrap_or_else(|| shared.tests.clone())).await?;
        // A failure of the candidate's own tests only counts when they pass
        // on the unchanged code; checked once per command, and only when
        // needed, since a pass needs no such check.
        if let Some(own) = own.filter(|_| !out.success() && !out.timed_out) {
            let mut cache = shared.own_ok.lock().await;
            let ok = match cache.get(own) {
                Some(&ok) => ok,
                None => {
                    let ok = runner
                        .run(dir, own)
                        .await
                        .map_err(|e| e.to_string())?
                        .success();
                    cache.insert(own.clone(), ok);
                    ok
                }
            };
            drop(cache);
            if !ok {
                out = try_with(shared.tests.clone()).await?;
            }
        }
        let text = format!("{}\n{}", out.stdout, out.stderr);
        let status =
            crate::builtin_mutation::status(shared.language, out.success(), out.timed_out, &text);
        results.push((i, (status, one.elapsed().as_secs())));
    }
}

fn rule_priority(kind: attestmr_analysis::rules::RuleChangeKind) -> u8 {
    use attestmr_analysis::rules::RuleChangeKind as K;
    match kind {
        K::GuardRemoved => 0,
        K::EffectRemoved => 1,
        K::ErrorChanged => 2,
        K::BoundaryChanged => 3,
        K::ConditionChanged => 4,
        K::ValueChanged => 5,
        K::DefaultChanged => 6,
    }
}

/// Most changed rules put back per run; each is one run of the related tests.
const MAX_RULES: usize = 12;

/// Each business rule the change alters, put back to its old version alone,
/// with the related tests run against it: when they still pass, no test
/// tells the old rule from the new one, and a silent change would go
/// unnoticed. None when no rule changed.
#[allow(clippy::too_many_arguments)]
async fn rule_pins(
    s: &CodeServices,
    project: &attestmr_core::config::ProjectConfig,
    services: &[attestmr_sandbox::ServiceSpec],
    language: Language,
    image: &str,
    (repo, base, branch): (&Path, &str, &str),
    all: &ChangedLines,
    source: &ChangedLines,
    timeout_secs: u64,
) -> Result<Option<serde_json::Value>, StepError> {
    let files = attestmr_analysis::diff::file_versions(repo, base, branch).map_err(failed)?;
    let mut changes = attestmr_analysis::rules::rule_changes(&files, all);
    changes.retain(|c| source.files.contains_key(&c.file));
    if changes.is_empty() {
        return Ok(None);
    }
    let listed = |c: &attestmr_analysis::rules::RuleChange, verdict: &(serde_json::Value, &str)| {
        serde_json::json!({
            "file": c.file, "line": c.line, "function": c.function, "kind": c.kind,
            "before": c.before, "after": c.after, "pinned": verdict.0, "status": verdict.1,
            "moved_to": c.moved_to,
        })
    };
    // When the time box cannot fit every rule, the ones whose silent loss
    // costs most go first: a removed check or effect before a changed value.
    let mut checkable: Vec<usize> = changes
        .iter()
        .enumerate()
        .filter(|(_, c)| c.reverted.is_some())
        .map(|(i, _)| i)
        .collect();
    checkable.sort_by_key(|&i| (rule_priority(changes[i].kind), i));
    checkable.truncate(MAX_RULES);
    // The tests that reach each changed function, so each rule runs only
    // those instead of everything related to the whole change.
    let map = attestmr_analysis::codemap::build(repo, base, branch, all);
    let own_tests = |c: &attestmr_analysis::rules::RuleChange| -> Option<String> {
        let impact = map
            .impacts
            .iter()
            .find(|i| i.file == c.file && i.symbol == c.function && !i.ambiguous)?;
        let files: Vec<String> = impact
            .tests
            .iter()
            .filter_map(|t| t.split("::").next().map(str::to_owned))
            .collect::<std::collections::BTreeSet<_>>()
            .into_iter()
            .collect();
        let narrowed: Option<Vec<String>> = project
            .test_commands
            .iter()
            .map(|cmd| crate::related_tests::only_tests(cmd, &files))
            .collect();
        narrowed.map(|n| n.join(" && "))
    };
    let given: Vec<crate::builtin_mutation::Candidate> = checkable
        .iter()
        .filter_map(|&i| {
            let c = &changes[i];
            Some(crate::builtin_mutation::Candidate {
                tests: own_tests(c),
                file: c.file.clone(),
                line: c.line,
                description: format!(
                    "{}: {}",
                    c.kind.describe(),
                    attestmr_analysis::rules::summary(c)
                ),
                mutated: c.reverted.clone()?,
            })
        })
        .collect();
    let mut result = serde_json::json!({});
    // pinned: true (a test notices the old rule), false (none does) or null,
    // with the reason in status.
    let mut pinned: BTreeMap<usize, (serde_json::Value, &str)> = BTreeMap::new();
    if !given.is_empty() {
        let tmp = tempfile::tempdir().map_err(failed)?;
        let work = tmp.path().join("work");
        clone_branch(repo, branch, &work).await.map_err(failed)?;
        let r = builtin(
            s,
            project,
            services,
            language,
            image,
            &work,
            source,
            None,
            timeout_secs,
            Some(given),
        )
        .await?;
        if let Some(e) = r["error"].as_str() {
            result["error"] = e.into();
        }
        result["tests"] = r["tests"].clone();
        result["seconds"] = r["seconds"].clone();
        result["parallel"] = r["parallel"].clone();
        for (k, status) in r["statuses"].as_array().into_iter().flatten().enumerate() {
            let v = match status.as_str() {
                None => continue,
                Some("killed") => (serde_json::Value::Bool(true), "pinned"),
                Some("survived") => (serde_json::Value::Bool(false), "not_pinned"),
                Some("timeout") => (serde_json::Value::Null, "timed_out"),
                Some(_) => (serde_json::Value::Null, "did_not_build"),
            };
            if let Some(&i) = checkable.get(k) {
                pinned.insert(i, v);
            }
        }
        if r["timed_out"] == true {
            result["budget_exhausted"] = true.into();
        }
    }
    result["changes"] = changes
        .iter()
        .enumerate()
        .map(|(i, c)| {
            let fallback = if c.reverted.is_none() {
                (serde_json::Value::Null, "cannot_put_back")
            } else if checkable.contains(&i) {
                (serde_json::Value::Null, "out_of_time")
            } else {
                (serde_json::Value::Null, "over_limit")
            };
            listed(c, pinned.get(&i).unwrap_or(&fallback))
        })
        .collect();
    Ok(Some(result))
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
        let mutate = policy.enabled || required_by_risk;
        if !mutate && !policy.rules {
            return Ok(StepOutcome::Skipped {
                reason: "mutation testing is not enabled and not required by risk routing".into(),
            });
        }
        let repo = PathBuf::from(&ctx.run.repo);
        let branch = work_branch(ctx)?;
        let services =
            crate::visible::project_services(&repo, &ctx.run.base_ref, &s.config.project)
                .map_err(failed)?;
        let all = changed_lines(&repo, &ctx.run.base_ref, &branch).map_err(failed)?;
        let mut source = all.clone();
        source.files.retain(|f, _| !is_test_path(f));
        // In a monorepo, the component with the most changed source lines is
        // mutated, with its own toolchain; the others keep their tests.
        let busiest = source
            .files
            .iter()
            .max_by_key(|(_, l)| l.len())
            .map(|(f, _)| f.clone())
            .unwrap_or_default();
        let project = s.config.project.for_file(&busiest);
        if let Some(c) = s
            .config
            .project
            .components
            .iter()
            .filter(|c| c.contains(&busiest))
            .max_by_key(|c| c.path.len())
        {
            source.files.retain(|f, _| c.contains(f));
        }
        let Some(language) = project.languages.first().copied() else {
            return Ok(StepOutcome::Skipped {
                reason: "no project language configured".into(),
            });
        };
        let image = s
            .config
            .sandbox
            .images
            .get(&language)
            .cloned()
            .ok_or_else(|| failed(format!("no sandbox image for {language:?}")))?;
        let rules = if policy.rules {
            rule_pins(
                s,
                &project,
                &services,
                language,
                &image,
                (&repo, &ctx.run.base_ref, &branch),
                &all,
                &source,
                policy.timeout_secs,
            )
            .await?
        } else {
            None
        };
        if !mutate {
            let Some(rules) = rules else {
                return Ok(StepOutcome::Skipped {
                    reason: "mutation testing is not enabled and no business rule changed".into(),
                });
            };
            let payload = serde_json::json!({ "rules": rules });
            ctx.store
                .append_event(
                    ctx.run.id,
                    Some(StepKind::Mutation),
                    "mutation.report",
                    &payload,
                )
                .await?;
            return Ok(StepOutcome::Completed(payload));
        }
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
        let mut results = BTreeMap::new();
        for which in [Suite::Visible, Suite::Hidden] {
            if which == Suite::Hidden && suite.is_none() {
                continue;
            }
            let tmp = tempfile::tempdir().map_err(failed)?;
            let work = tmp.path().join("work");
            clone_branch(&repo, &branch, &work).await.map_err(failed)?;
            if !matches!(
                language,
                Language::Python | Language::Typescript | Language::Javascript | Language::Rust
            ) {
                // Hidden tests for these languages are black-box and need the
                // service; only the visible tests are mutated.
                if which == Suite::Visible {
                    let r = builtin(
                        s,
                        &project,
                        &services,
                        language,
                        &image,
                        &work,
                        &target,
                        sampled.clone(),
                        policy.timeout_secs,
                        None,
                    )
                    .await?;
                    results.insert("visible", r);
                }
                continue;
            }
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
            let tests = test_command(language, &project.test_commands, which);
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
                    network: crate::visible::test_network(&services, project.shared_localhost),
                    limits: Limits {
                        timeout: Duration::from_secs(policy.timeout_secs),
                        ..Limits::from_config(&s.config.sandbox)
                    },
                    output_limit: s.config.sandbox.output_limit_bytes,
                    mounts: vec![],
                    docker: None,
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
            "rules": rules,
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
