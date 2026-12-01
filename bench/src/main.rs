//! pg-bench: measures ProofGate against simpler review setups on injected
//! defects, clean changes and small feature tasks.

mod corpus;
mod inject;
mod rng;

use std::path::PathBuf;

use anyhow::Result;
use clap::{Parser, Subcommand};

#[derive(Debug, Parser)]
#[command(name = "pg-bench", about = "ProofGate benchmark")]
struct Cli {
    /// The bench/ directory (corpus.toml, tasks/, results/).
    #[arg(long, default_value = "bench")]
    dir: PathBuf,
    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Clone the corpus repositories at their pinned commits into bench/.cache.
    Fetch,
    /// Build injected and clean merge requests for the given seeds.
    Inject {
        #[arg(long, value_delimiter = ',', default_value = "1,2,3")]
        seeds: Vec<u64>,
        #[arg(long, default_value_t = 1)]
        per_defect: usize,
        #[arg(long, default_value_t = 4)]
        clean: usize,
    },
}

fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .init();
    let cli = Cli::parse();
    let cache = cli.dir.join(".cache");
    let repos = corpus::load(&cli.dir)?;
    match cli.command {
        Command::Fetch => {
            for r in &repos {
                let d = corpus::fetch(&cache, r)?;
                println!("{} {} -> {}", r.name, &r.commit[..12], d.display());
            }
        }
        Command::Inject {
            seeds,
            per_defect,
            clean,
        } => {
            for seed in seeds {
                let mut mrs = corpus::injected(&cache, &repos, seed, per_defect)?;
                mrs.extend(corpus::clean(&cache, &repos, seed, clean)?);
                let path = cache.join(format!("mrs-seed{seed}.json"));
                std::fs::write(&path, serde_json::to_string_pretty(&mrs)?)?;
                let cheats = mrs
                    .iter()
                    .filter(|m| matches!(&m.truth, corpus::Truth::Injected { defect, .. } if defect.cheat_kind().is_some()))
                    .count();
                println!(
                    "seed {seed}: {} merge requests ({cheats} test-cheating) -> {}",
                    mrs.len(),
                    path.display()
                );
            }
        }
    }
    Ok(())
}
