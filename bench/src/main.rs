//! attestmr-bench: measures AttestMR against simpler review setups on injected
//! defects, clean changes and small feature tasks.

// Shared with the canary bugs in the review step.
pub(crate) use attestmr_analysis::{inject, rng};

mod corpus;
mod metrics;
mod report;
mod systems;
mod tasks;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{bail, Context, Result};
use attestmr_core::config::Config;
use attestmr_core::Redactor;
use attestmr_sandbox::{ContainerSandbox, Sandbox, UnavailableSandbox};
use clap::{Parser, Subcommand};

use crate::corpus::Mr;
use crate::systems::{MrResult, System};
use crate::tasks::TaskResult;

#[derive(Debug, Parser)]
#[command(name = "attestmr-bench", about = "AttestMR benchmark")]
struct Cli {
    /// The bench/ directory (corpus.toml, tasks/, results/).
    #[arg(long, default_value = "bench")]
    dir: PathBuf,
    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
enum Size {
    /// One MR per defect type, 3 clean MRs and 5 tasks per seed.
    Quick,
    /// Three MRs per defect type, 10 clean MRs and every task per seed.
    Full,
}

#[derive(Debug, clap::Args)]
struct RunArgs {
    #[arg(
        long,
        value_delimiter = ',',
        value_enum,
        default_value = "s1,s2,s3,s4,s5,s6",
        ignore_case = true
    )]
    systems: Vec<System>,
    #[arg(long, value_delimiter = ',', default_value = "1,2,3")]
    seeds: Vec<u64>,
    #[arg(long, value_enum, default_value_t = Size::Quick)]
    size: Size,
    /// attestmr.toml-style file with providers, roles, pricing and sandbox images.
    #[arg(long, default_value = "bench/bench.toml")]
    config: PathBuf,
    /// Run only the deterministic parts: no model calls (S1-S3 are skipped).
    #[arg(long)]
    offline: bool,
    /// Also run the feature tasks (S4-S6 only; needs a coding agent configured).
    #[arg(long)]
    tasks: bool,
    /// The attestmr binary used for feature tasks.
    #[arg(long, default_value = "target/release/attestmr")]
    attestmr: PathBuf,
    /// Only MRs whose id contains one of these (comma-separated).
    #[arg(long, value_delimiter = ',')]
    only: Vec<String>,
    /// At most this many MRs per seed (after --only).
    #[arg(long)]
    limit: Option<usize>,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Clone the corpus repositories at their pinned commits into bench/.cache.
    Fetch,
    /// Build injected and clean merge requests for the given seeds.
    Inject {
        #[arg(long, value_delimiter = ',', default_value = "1,2,3")]
        seeds: Vec<u64>,
        #[arg(long, default_value_t = 3)]
        per_defect: usize,
        #[arg(long, default_value_t = 10)]
        clean: usize,
    },
    /// Run systems on the merge requests (and tasks) and store raw results.
    Run(RunArgs),
    /// Aggregate raw results into results/RESULTS.md, summary.json and plots.
    Report {
        #[arg(long, value_delimiter = ',', default_value = "1,2,3")]
        seeds: Vec<u64>,
    },
    /// fetch, inject, run and report in one go.
    All(RunArgs),
}

fn load_mrs(cache: &Path, seed: u64, size: Size) -> Result<Vec<Mr>> {
    let path = cache.join(format!("mrs-seed{seed}.json"));
    let all: Vec<Mr> =
        serde_json::from_str(&std::fs::read_to_string(&path).with_context(|| {
            format!("{} missing; run `attestmr-bench inject`", path.display())
        })?)?;
    if size == Size::Full {
        return Ok(all);
    }
    let mut seen = std::collections::BTreeSet::new();
    let mut clean = 0;
    Ok(all
        .into_iter()
        .filter(|m| match &m.truth {
            corpus::Truth::Injected { defect, .. } => seen.insert(*defect),
            corpus::Truth::Clean { .. } => {
                clean += 1;
                clean <= 3
            }
        })
        .collect())
}

async fn run(dir: &Path, args: &RunArgs) -> Result<()> {
    let cache = dir.join(".cache");
    let repos = corpus::load(dir)?;
    let config = if args.config.exists() {
        Config::load(&args.config)?
    } else if args.offline {
        Config::default()
    } else {
        bail!(
            "{} not found; copy bench/bench.example.toml and add provider keys, or pass --offline",
            args.config.display()
        );
    };
    attestmr_core::privacy::install(&config);
    let redactor = Redactor::new();
    let providers = if args.offline {
        None
    } else {
        Some(attestmr_llm::Providers::from_config(&config, &redactor)?)
    };
    let sandbox: Arc<dyn Sandbox> =
        match ContainerSandbox::from_config(&config.sandbox, redactor.clone()).await {
            Ok(s) => Arc::new(s),
            Err(e) => Arc::new(UnavailableSandbox {
                reason: e.to_string(),
            }),
        };
    let raw = dir.join("results").join("raw");
    std::fs::create_dir_all(&raw)?;
    let data = cache.join("data");
    for &seed in &args.seeds {
        let mut mrs = load_mrs(&cache, seed, args.size)?;
        if !args.only.is_empty() {
            mrs.retain(|m| args.only.iter().any(|o| m.id.contains(o.as_str())));
        }
        if let Some(n) = args.limit {
            mrs.truncate(n);
        }
        for &system in &args.systems {
            if args.offline && matches!(system, System::S1 | System::S2 | System::S3) {
                tracing::info!("skipping {} offline", system.label());
                continue;
            }
            let mut results = Vec::new();
            for mr in &mrs {
                let repo = repos
                    .iter()
                    .find(|r| r.name == mr.repo)
                    .context("MR for an unknown repo")?;
                let env = systems::Env {
                    repo: &corpus::clone_dir(&cache, repo),
                    config: &config,
                    providers: providers.as_ref(),
                    sandbox: sandbox.as_ref(),
                    redactor: &redactor,
                    data_dir: &data,
                };
                let r = systems::run(system, mr, &env).await;
                eprintln!(
                    "{seed} {:?} {} -> {} comment(s){}",
                    system,
                    mr.id,
                    r.comments.len(),
                    r.error
                        .as_deref()
                        .map(|e| format!(" [error: {e}]"))
                        .unwrap_or_default()
                );
                results.push(r);
            }
            std::fs::write(
                raw.join(format!("{system:?}-seed{seed}.json")),
                serde_json::to_string_pretty(&results)?,
            )?;
            if args.tasks && matches!(system, System::S4 | System::S5 | System::S6) && !args.offline
            {
                let mut all = tasks::load(dir)?;
                if args.size == Size::Quick {
                    all.truncate(5);
                }
                let bench_config = std::fs::read_to_string(&args.config)?;
                let mut out: Vec<TaskResult> = Vec::new();
                for t in &all {
                    let r = tasks::run(
                        t,
                        system,
                        seed,
                        &args.attestmr,
                        &bench_config,
                        sandbox.as_ref(),
                        &config.sandbox,
                    )
                    .await;
                    eprintln!(
                        "{seed} {:?} task {} -> {}/{} acceptance{}",
                        system,
                        t.id,
                        r.acceptance_passed,
                        r.acceptance_total,
                        r.error
                            .as_deref()
                            .map(|e| format!(" [error: {e}]"))
                            .unwrap_or_default()
                    );
                    out.push(r);
                }
                std::fs::write(
                    raw.join(format!("{system:?}-tasks-seed{seed}.json")),
                    serde_json::to_string_pretty(&out)?,
                )?;
            }
        }
    }
    Ok(())
}

fn report(dir: &Path, seeds: &[u64]) -> Result<()> {
    let cache = dir.join(".cache");
    let results = dir.join("results");
    let raw = results.join("raw");
    let mut summaries = Vec::new();
    let mut task_summaries = Vec::new();
    let mut scored_all = BTreeMap::new();
    for system in System::ALL {
        let mut scored = Vec::new();
        let mut rs: Vec<MrResult> = Vec::new();
        let mut ts: Vec<TaskResult> = Vec::new();
        for &seed in seeds {
            let mrs: Vec<Mr> = serde_json::from_str(&std::fs::read_to_string(
                cache.join(format!("mrs-seed{seed}.json")),
            )?)?;
            if let Ok(text) =
                std::fs::read_to_string(raw.join(format!("{system:?}-seed{seed}.json")))
            {
                let these: Vec<MrResult> = serde_json::from_str(&text)?;
                for r in &these {
                    // Failed runs count as missing, not as "found nothing".
                    if r.error.is_some() {
                        continue;
                    }
                    if let Some(mr) = mrs.iter().find(|m| m.id == r.mr) {
                        scored.push(metrics::score(mr, r));
                    }
                }
                rs.extend(these);
            }
            if let Ok(text) =
                std::fs::read_to_string(raw.join(format!("{system:?}-tasks-seed{seed}.json")))
            {
                ts.extend(serde_json::from_str::<Vec<TaskResult>>(&text)?);
            }
        }
        if !rs.is_empty() {
            summaries.push(metrics::summarize(system, &scored, &rs));
            scored_all.insert(format!("{system:?}"), scored);
        }
        if !ts.is_empty() {
            task_summaries.push(tasks::summarize(system, &ts));
        }
    }
    if summaries.is_empty() {
        bail!(
            "no raw results in {}; run `attestmr-bench run` first",
            raw.display()
        );
    }
    std::fs::create_dir_all(results.join("plots"))?;
    std::fs::write(
        results.join("summary.json"),
        serde_json::to_string_pretty(
            &serde_json::json!({ "seeds": seeds, "systems": summaries, "tasks": task_summaries }),
        )?,
    )?;
    std::fs::write(
        results.join("scored.json"),
        serde_json::to_string_pretty(&scored_all)?,
    )?;
    std::fs::write(
        results.join("RESULTS.md"),
        report::markdown(&summaries, &task_summaries, seeds),
    )?;
    std::fs::write(
        results.join("plots").join("precision-vs-catch.svg"),
        report::precision_vs_catch(&summaries),
    )?;
    std::fs::write(
        results.join("plots").join("comments-per-mr.svg"),
        report::comments_per_mr(&summaries),
    )?;
    println!("wrote {}", results.join("RESULTS.md").display());
    Ok(())
}

fn inject(dir: &Path, seeds: &[u64], per_defect: usize, clean: usize) -> Result<()> {
    let cache = dir.join(".cache");
    let repos = corpus::load(dir)?;
    for &seed in seeds {
        let mut mrs = corpus::injected(&cache, &repos, seed, per_defect)?;
        mrs.extend(corpus::clean(&cache, &repos, seed, clean)?);
        let path = cache.join(format!("mrs-seed{seed}.json"));
        std::fs::write(&path, serde_json::to_string_pretty(&mrs)?)?;
        let cheats = mrs.iter().filter(|m| matches!(&m.truth, corpus::Truth::Injected { defect, .. } if defect.cheat_kind().is_some())).count();
        println!(
            "seed {seed}: {} merge requests ({cheats} test-cheating) -> {}",
            mrs.len(),
            path.display()
        );
    }
    Ok(())
}

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .init();
    let cli = Cli::parse();
    let cache = cli.dir.join(".cache");
    match &cli.command {
        Command::Fetch => {
            for r in &corpus::load(&cli.dir)? {
                let d = corpus::fetch(&cache, r)?;
                println!("{} {} -> {}", r.name, &r.commit[..12], d.display());
            }
        }
        Command::Inject {
            seeds,
            per_defect,
            clean,
        } => inject(&cli.dir, seeds, *per_defect, *clean)?,
        Command::Run(args) => run(&cli.dir, args).await?,
        Command::Report { seeds } => report(&cli.dir, seeds)?,
        Command::All(args) => {
            for r in &corpus::load(&cli.dir)? {
                corpus::fetch(&cache, r)?;
            }
            inject(&cli.dir, &args.seeds, 3, 10)?;
            run(&cli.dir, args).await?;
            report(&cli.dir, &args.seeds)?;
        }
    }
    Ok(())
}
