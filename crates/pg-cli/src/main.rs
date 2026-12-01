use anyhow::Result;
use clap::Parser;
use tracing_subscriber::EnvFilter;

/// Turn business documents into reviewed merge requests.
#[derive(Debug, Parser)]
#[command(name = "proofgate", version, about)]
struct Cli {}

#[tokio::main]
async fn main() -> Result<()> {
    // Logs go to stderr so stdout stays machine-readable for the editor extension and CI.
    tracing_subscriber::fmt()
        .with_env_filter(EnvFilter::from_env("PROOFGATE_LOG"))
        .with_writer(std::io::stderr)
        .init();
    let _cli = Cli::parse();
    tracing::debug!("no command given");
    Ok(())
}
