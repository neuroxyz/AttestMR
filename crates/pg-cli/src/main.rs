mod commands;
mod context;

use std::path::PathBuf;

use anyhow::Result;
use clap::{Parser, Subcommand};
use tracing_subscriber::EnvFilter;

/// Turn business documents into reviewed merge requests.
#[derive(Debug, Parser)]
#[command(name = "proofgate", version, about)]
struct Cli {
    /// Path to proofgate.toml.
    #[arg(long, global = true, default_value = "proofgate.toml")]
    config: PathBuf,
    /// Where runs, events and sealed tests are stored. Must be outside the repository.
    #[arg(long, global = true, env = "PROOFGATE_DATA_DIR")]
    data_dir: Option<PathBuf>,
    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Write a commented proofgate.toml in the current directory.
    Init {
        /// Overwrite an existing file.
        #[arg(long)]
        force: bool,
    },
    /// Inspect and continue runs.
    Run {
        #[command(subcommand)]
        command: RunCommand,
    },
    /// Print a run's event log.
    Events {
        id: String,
        /// One JSON object per line.
        #[arg(long)]
        json: bool,
        /// Only events of this kind, e.g. step.transition.
        #[arg(long)]
        kind: Option<String>,
    },
    /// Allow-listing HTTPS proxy used inside the sandbox for dependency installation.
    #[command(hide = true)]
    SandboxProxy {
        #[arg(long, default_value = "0.0.0.0:3128")]
        listen: String,
        /// Comma-separated host names; `*.example.com` allows subdomains.
        #[arg(long, value_delimiter = ',', required = true)]
        allow: Vec<String>,
    },
}

#[derive(Debug, Subcommand)]
enum RunCommand {
    /// Show a run's status, steps and cost.
    Status {
        id: String,
        #[arg(long)]
        json: bool,
    },
    /// Continue a run after a crash, a failure or a budget increase.
    Resume { id: String },
    /// List recent runs.
    List {
        #[arg(long, default_value_t = 20)]
        limit: u32,
    },
}

#[tokio::main]
async fn main() -> Result<()> {
    // Logs go to stderr so stdout stays machine-readable for the editor extension and CI.
    tracing_subscriber::fmt()
        .with_env_filter(EnvFilter::from_env("PROOFGATE_LOG"))
        .with_writer(std::io::stderr)
        .init();
    let cli = Cli::parse();
    if let Command::SandboxProxy { listen, allow } = cli.command {
        // Long-running and logs from many tasks, so it must not hold the stdout lock below.
        return commands::sandbox_proxy(&listen, allow).await;
    }
    let mut out = std::io::stdout().lock();
    match cli.command {
        Command::SandboxProxy { .. } => Ok(()),
        Command::Init { force } => commands::init(&cli.config, force, &mut out),
        Command::Run { command } => {
            let ctx = context::Context::load(&cli.config, cli.data_dir.as_deref()).await?;
            match command {
                RunCommand::Status { id, json } => {
                    commands::status(&ctx, &id, json, &mut out).await
                }
                RunCommand::Resume { id } => commands::resume(&ctx, &id, &mut out).await,
                RunCommand::List { limit } => commands::list(&ctx, limit, &mut out).await,
            }
        }
        Command::Events { id, json, kind } => {
            let ctx = context::Context::load(&cli.config, cli.data_dir.as_deref()).await?;
            commands::events(&ctx, &id, json, kind.as_deref(), &mut out).await
        }
    }
}
