mod commands;
mod context;
mod serve;

use std::path::PathBuf;

use std::io::Write;

use anyhow::Result;
use clap::{Parser, Subcommand};
use tracing_subscriber::EnvFilter;

/// Turn business documents into reviewed merge requests.
#[derive(Debug, Parser)]
#[command(name = "attestmr", version, about)]
struct Cli {
    /// Path to attestmr.toml.
    #[arg(long, global = true, default_value = "attestmr.toml")]
    config: PathBuf,
    /// Where runs, events and sealed tests are stored. Must be outside the repository.
    #[arg(long, global = true, env = "ATTESTMR_DATA_DIR")]
    data_dir: Option<PathBuf>,
    /// Let the hidden-test author be the same model as the coder (weakens the exam).
    #[arg(long, global = true)]
    allow_same_model: bool,
    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Write a commented attestmr.toml in the current directory.
    Init {
        /// Overwrite an existing file.
        #[arg(long)]
        force: bool,
        /// The repository to detect languages, frameworks and commands in.
        #[arg(long, default_value = ".")]
        repo: PathBuf,
        /// Write the plain template without looking at the repository.
        #[arg(long)]
        no_detect: bool,
    },
    /// Inspect and continue runs.
    Run {
        #[command(subcommand)]
        command: RunCommand,
    },
    /// Start a run from business documents (.md, .txt, .pdf, .docx, .html).
    Ingest {
        #[arg(required = true)]
        files: Vec<PathBuf>,
        /// Repository the change is for.
        #[arg(long, default_value = ".")]
        repo: PathBuf,
        /// Branch or ref to build on; defaults to the repository's current branch.
        #[arg(long)]
        base: Option<String>,
        /// Language of the documents: auto, en or bn. Bangla makes the spec bilingual.
        #[arg(long, default_value = "auto")]
        lang: String,
        /// Print the new run as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Review, answer and approve a run's spec.
    Spec {
        #[command(subcommand)]
        command: SpecCommand,
    },
    /// Apply `/attestmr ...` commands from a merge request comment.
    Comment {
        run: String,
        /// Forge-authenticated author of the comment.
        #[arg(long)]
        author: String,
        /// The comment text.
        #[arg(long)]
        body: String,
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
    /// Print the merge request report for a run as it stands.
    Report {
        run: String,
        /// Also exit non-zero when the report has blocking items.
        #[arg(long)]
        check: bool,
        /// Report, blocking reasons and finding locations as JSON.
        #[arg(long)]
        json: bool,
    },
    /// The hidden acceptance tests, as a permanent suite.
    Acceptance {
        #[command(subcommand)]
        command: AcceptanceCommand,
    },
    /// Estimate the model cost of a run's remaining steps.
    Estimate {
        run: String,
        #[arg(long)]
        json: bool,
    },
    /// Re-run proven findings' proofs on the current branch head; fails while
    /// any defect is still there.
    Verify {
        /// One run; every open run with proven findings by default.
        run: Option<String>,
    },
    /// Review findings' executable proofs.
    Proof {
        #[command(subcommand)]
        command: ProofCommand,
    },
    /// Check the configuration against this repository before a first run:
    /// install, build and test every component in the sandbox, with its
    /// services. No model is called.
    Doctor {
        #[arg(long, default_value = ".")]
        repo: PathBuf,
        /// Only this component.
        #[arg(long)]
        component: Option<String>,
    },
    /// Time changed functions on two revisions; report clear slowdowns.
    Perf {
        #[arg(long, default_value = "main")]
        base: String,
        #[arg(long, default_value = "HEAD")]
        head: String,
        #[arg(long, default_value = ".")]
        repo: PathBuf,
    },
    /// Prove or disprove the comments other reviewers (CodeRabbit, Copilot,
    /// people) left on a run's merge request, and post a summary.
    ProveComments {
        run: String,
        /// Only comments by these users; every other reviewer by default.
        #[arg(long, value_delimiter = ',')]
        authors: Vec<String>,
    },
    /// Audit evidence for a run (ISO 27001, SOC 2 change management):
    /// approvals, checks, team policy outcomes and the signed attestation.
    Evidence {
        run: String,
        #[arg(long, default_value = "evidence")]
        out: PathBuf,
        #[arg(long, default_value = "ATTESTMR_SIGNING_KEY")]
        key_env: String,
    },
    /// Signed in-toto attestations of runs: who wrote it, what checked it,
    /// who approved it.
    Attest {
        #[command(subcommand)]
        command: AttestCommand,
    },
    /// Production incidents linked to the merge requests that introduced
    /// them: flagged by AttestMR, or missed.
    Incidents {
        #[command(subcommand)]
        command: IncidentsCommand,
    },
    /// Call the functions changed between two revisions with generated
    /// inputs on both; fails when any result differs. For refactors.
    Equivalence {
        #[arg(long, default_value = "main")]
        base: String,
        #[arg(long, default_value = "HEAD")]
        head: String,
        #[arg(long, default_value = ".")]
        repo: PathBuf,
        /// Generated inputs per function.
        #[arg(long, default_value_t = 200)]
        inputs: usize,
        #[arg(long)]
        json: bool,
    },
    /// Replay the model-free checks on recent merged changes and compare
    /// them with which changes later needed a fix or a revert.
    Backtest {
        #[arg(long, default_value = ".")]
        repo: PathBuf,
        #[arg(long, default_value = "main")]
        branch: String,
        /// How many of the latest changes to replay.
        #[arg(long, default_value_t = 50)]
        last: usize,
        /// A fix this many days after a change still counts against it.
        #[arg(long, default_value_t = 90)]
        window_days: i64,
        #[arg(long)]
        json: bool,
    },
    /// Model-free checks on any branch: test cheating and risk. Fails on a
    /// blocking cheating finding.
    Check {
        #[arg(long, default_value = "main")]
        base: String,
        #[arg(long, default_value = "HEAD")]
        head: String,
        #[arg(long, default_value = ".")]
        repo: PathBuf,
    },
    /// Review a change someone else wrote (a person, Copilot, any agent):
    /// tests, cheating, security, mutation, the static leads reviews often
    /// miss, and the blind review where only a proven finding blocks. No
    /// code is written or pushed. With --mr, the report and findings are
    /// posted on that merge request.
    Review {
        #[arg(long, default_value = "main")]
        base: String,
        #[arg(long, default_value = "HEAD")]
        head: String,
        #[arg(long, default_value = ".")]
        repo: PathBuf,
        /// What the change is for; the review checks it against this.
        #[arg(long, default_value = "")]
        title: String,
        #[arg(long, default_value = "", conflicts_with = "description_file")]
        description: String,
        /// The merge request description, from a file (`-` for stdin).
        #[arg(long)]
        description_file: Option<PathBuf>,
        /// Merge request number to post the review on (needs [forge]).
        #[arg(long)]
        mr: Option<u64>,
        /// Exit with an error when something blocks.
        #[arg(long)]
        check: bool,
    },
    /// Risk score of a change, with the contribution of every factor.
    Risk {
        #[arg(long, default_value = "main")]
        base: String,
        #[arg(long, default_value = "HEAD")]
        head: String,
        #[arg(long, default_value = ".")]
        repo: PathBuf,
    },
    /// Reviewer verdicts and precision.
    Learn {
        #[command(subcommand)]
        command: LearnCommand,
    },
    /// Review statistics for a repository: precision, proof rate, false
    /// positives, time to ready and cost.
    Stats {
        #[arg(long, default_value = ".")]
        repo: PathBuf,
        /// Also write a static HTML page here.
        #[arg(long)]
        html: Option<PathBuf>,
        #[arg(long)]
        json: bool,
    },
    /// Repository conventions learned from dismissals; inactive until approved.
    Conventions {
        #[command(subcommand)]
        command: ConventionsCommand,
    },
    /// Incident memory used to give reviewers history notes.
    Memory {
        #[command(subcommand)]
        command: MemoryCommand,
    },
    /// Security checks.
    Security {
        #[command(subcommand)]
        command: SecurityCommand,
    },
    /// Manage the key that seals hidden acceptance tests.
    Seal {
        #[command(subcommand)]
        command: SealCommand,
    },
    /// Serve forge webhooks and the JSON API used by the editor extension.
    Serve {
        #[arg(long, default_value = "127.0.0.1:8080")]
        listen: String,
        /// Also infer verdicts for every run at this interval; 0 turns it off.
        #[arg(long, default_value_t = 60)]
        learn_every_minutes: u64,
    },
    /// Act on the forge event that started this CI job (GitHub Actions or GitLab CI).
    CiEvent {
        /// Business documents to start a run from when the merge request has none.
        #[arg(long, num_args = 1.., value_delimiter = ',')]
        documents: Vec<PathBuf>,
        #[arg(long, default_value = ".")]
        repo: PathBuf,
        #[arg(long, default_value = "auto")]
        lang: String,
    },
    /// A git pre-push hook that runs `attestmr check` on what is pushed:
    /// cheating findings block the push, leads and changed business rules
    /// are printed.
    Hook {
        #[command(subcommand)]
        action: HookCommand,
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
enum HookCommand {
    /// Write `.git/hooks/pre-push`; an existing hook is left alone unless --force.
    Install {
        #[arg(long, default_value = ".")]
        repo: PathBuf,
        #[arg(long)]
        force: bool,
    },
    /// Remove the hook `install` wrote; any other hook is left alone.
    Uninstall {
        #[arg(long, default_value = ".")]
        repo: PathBuf,
    },
}

#[derive(Debug, Subcommand)]
enum ConventionsCommand {
    /// Show every convention and its status.
    List {
        #[arg(long, default_value = ".")]
        repo: PathBuf,
    },
    /// Refresh proposals from dismissals, then approve or reject them.
    /// Without --approve/--reject, asks about each proposal on a terminal.
    Review {
        #[arg(long, default_value = ".")]
        repo: PathBuf,
        #[arg(long)]
        approve: Vec<String>,
        #[arg(long)]
        reject: Vec<String>,
        /// Who decides; defaults to the git user.
        #[arg(long = "as")]
        actor: Option<String>,
    },
}

#[derive(Debug, Subcommand)]
enum LearnCommand {
    /// Infer verdicts on posted findings from commits, commands and reactions.
    Sync {
        /// Only this run; all runs by default.
        #[arg(long)]
        run: Option<String>,
    },
}

#[derive(Debug, Subcommand)]
enum MemoryCommand {
    /// Rebuild the index from postmortems and bug-fix commits.
    Index {
        #[arg(long, default_value = ".")]
        repo: PathBuf,
    },
}

#[derive(Debug, Subcommand)]
enum SecurityCommand {
    /// Download current lists of popular packages for typosquat checks.
    RefreshPopular {
        #[arg(long, default_value_t = 5000)]
        limit: usize,
    },
}

#[derive(Debug, Subcommand)]
enum AttestCommand {
    /// Print a new Ed25519 key pair (keep the private one secret).
    Keygen,
    /// Sign the attestation of a run.
    Create {
        run: String,
        /// Environment variable with the private key.
        #[arg(long, default_value = "ATTESTMR_SIGNING_KEY")]
        key_env: String,
        #[arg(long)]
        out: Option<PathBuf>,
    },
    /// Check an attestation's signature and print its statement.
    Verify {
        file: PathBuf,
        #[arg(long)]
        public_key: String,
    },
}

#[derive(Debug, Subcommand)]
enum IncidentsCommand {
    /// Record an incident at file:line (from any alerting or log tool).
    Add {
        #[arg(long, default_value = ".")]
        repo: PathBuf,
        #[arg(long)]
        id: String,
        #[arg(long)]
        title: String,
        #[arg(long)]
        url: Option<String>,
        /// file:line of a failing frame; repeat for a stack, innermost first.
        #[arg(long = "at", required = true)]
        at: Vec<String>,
    },
    /// Import unresolved Sentry issues and link their stack frames.
    Sentry {
        #[arg(long, default_value = ".")]
        repo: PathBuf,
        #[arg(long, default_value = "https://sentry.io")]
        base_url: String,
        #[arg(long)]
        org: String,
        #[arg(long)]
        project: String,
        #[arg(long, default_value = "SENTRY_TOKEN")]
        token_env: String,
        #[arg(long, default_value = "14d")]
        period: String,
    },
}

#[derive(Debug, Subcommand)]
enum SealCommand {
    /// Print a new age key pair for ATTESTMR_SEAL_KEY.
    Keygen,
}

#[derive(Debug, Subcommand)]
enum SpecCommand {
    /// Print SPEC.md, or spec.json with --json.
    Show {
        run: String,
        #[arg(long)]
        json: bool,
    },
    /// Approve and freeze the spec.
    Approve {
        run: String,
        /// Who is approving; defaults to the git user.
        #[arg(long = "as")]
        actor: Option<String>,
        /// Approve despite unanswered questions or contradictions.
        #[arg(long)]
        accept_open_items: bool,
    },
    /// Edited documents: start a linked run with the new spec, show what
    /// changed, and reuse hidden tests of unchanged requirements.
    Update {
        run: String,
        #[arg(required = true)]
        files: Vec<PathBuf>,
        #[arg(long, default_value = "auto")]
        lang: String,
    },
    /// Answer an open question; the requirement is regenerated.
    Answer {
        run: String,
        requirement: String,
        /// Question id such as Q2; defaults to the first unanswered one.
        #[arg(long)]
        question: Option<String>,
        #[arg(long = "as")]
        actor: Option<String>,
        #[arg(required = true, trailing_var_arg = true)]
        text: Vec<String>,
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
    Resume {
        id: String,
        /// Start even if the cost estimate may pass policy.budgets.max_usd_per_run.
        #[arg(long)]
        yes: bool,
    },
    /// List recent runs.
    List {
        #[arg(long, default_value_t = 20)]
        limit: u32,
        #[arg(long)]
        json: bool,
    },
}

#[derive(Debug, Subcommand)]
enum AcceptanceCommand {
    /// Open a draft merge request adding the run's hidden tests to the
    /// repository (needs `[policy.hidden_tests] publish_after_approval`).
    Publish { run: String },
}

#[derive(Debug, Subcommand)]
enum ProofCommand {
    /// Run a review finding's proof in the sandbox against the work branch and its base.
    Run { run: String, finding: String },
}

#[tokio::main]
async fn main() -> Result<()> {
    // Logs go to stderr so stdout stays machine-readable for the editor extension and CI.
    tracing_subscriber::fmt()
        .with_env_filter(EnvFilter::from_env("ATTESTMR_LOG"))
        .with_writer(std::io::stderr)
        .init();
    let cli = Cli::parse();
    if let Command::Serve {
        listen,
        learn_every_minutes,
    } = &cli.command
    {
        let ctx =
            context::Context::load(&cli.config, cli.data_dir.as_deref(), cli.allow_same_model)
                .await?;
        return serve::serve(ctx, listen, *learn_every_minutes).await;
    }
    if let Command::CiEvent {
        documents,
        repo,
        lang,
    } = &cli.command
    {
        let ctx =
            context::Context::load(&cli.config, cli.data_dir.as_deref(), cli.allow_same_model)
                .await?;
        let starter = serve::Starter {
            documents: documents.clone(),
            repo: repo.clone(),
            lang: lang.clone(),
        };
        return serve::run_ci_event(ctx, starter).await;
    }
    if let Command::SandboxProxy { listen, allow } = cli.command {
        // Long-running and logs from many tasks, so it must not hold the stdout lock below.
        return commands::sandbox_proxy(&listen, allow).await;
    }
    let mut out = std::io::stdout().lock();
    match cli.command {
        Command::SandboxProxy { .. } | Command::Serve { .. } | Command::CiEvent { .. } => Ok(()),
        Command::Init {
            force,
            repo,
            no_detect,
        } => commands::init(
            &cli.config,
            force,
            (!no_detect).then_some(repo.as_path()),
            &mut out,
        ),
        Command::Seal {
            command: SealCommand::Keygen,
        } => commands::seal_keygen(&mut out),
        Command::Run { command } => {
            let ctx =
                context::Context::load(&cli.config, cli.data_dir.as_deref(), cli.allow_same_model)
                    .await?;
            match command {
                RunCommand::Status { id, json } => {
                    commands::status(&ctx, &id, json, &mut out).await
                }
                RunCommand::Resume { id, yes } => commands::resume(&ctx, &id, yes, &mut out).await,
                RunCommand::List { limit, json } => {
                    commands::list(&ctx, limit, json, &mut out).await
                }
            }
        }
        Command::Ingest {
            files,
            repo,
            base,
            lang,
            json,
        } => {
            let ctx =
                context::Context::load(&cli.config, cli.data_dir.as_deref(), cli.allow_same_model)
                    .await?;
            if json {
                let mut log = Vec::new();
                let id = commands::ingest(&ctx, &files, &repo, base, &lang, &mut log).await?;
                let run = ctx.store.load_run(id).await?;
                writeln!(
                    out,
                    "{}",
                    serde_json::json!({ "run": id.to_string(), "status": run.status })
                )?;
                Ok(())
            } else {
                commands::ingest(&ctx, &files, &repo, base, &lang, &mut out)
                    .await
                    .map(|_| ())
            }
        }
        Command::Spec { command } => {
            let ctx =
                context::Context::load(&cli.config, cli.data_dir.as_deref(), cli.allow_same_model)
                    .await?;
            match command {
                SpecCommand::Show { run, json } => commands::spec_show(&ctx, &run, json, &mut out),
                SpecCommand::Update { run, files, lang } => {
                    commands::spec_update(&ctx, &run, &files, &lang, &mut out).await
                }
                SpecCommand::Approve {
                    run,
                    actor,
                    accept_open_items,
                } => commands::spec_approve(&ctx, &run, actor, accept_open_items, &mut out).await,
                SpecCommand::Answer {
                    run,
                    requirement,
                    question,
                    actor,
                    text,
                } => {
                    commands::spec_answer(
                        &ctx,
                        &run,
                        &requirement,
                        question,
                        actor,
                        &text.join(" "),
                        &mut out,
                    )
                    .await
                }
            }
        }
        Command::Stats { repo, html, json } => {
            let ctx =
                context::Context::load(&cli.config, cli.data_dir.as_deref(), cli.allow_same_model)
                    .await?;
            commands::stats(&ctx, &repo, html.as_deref(), json, &mut out).await
        }
        Command::Conventions { command } => {
            let ctx =
                context::Context::load(&cli.config, cli.data_dir.as_deref(), cli.allow_same_model)
                    .await?;
            match command {
                ConventionsCommand::List { repo } => {
                    commands::conventions_list(&ctx, &repo, &mut out)
                }
                ConventionsCommand::Review {
                    repo,
                    approve,
                    reject,
                    actor,
                } => {
                    commands::conventions_review(&ctx, &repo, &approve, &reject, actor, &mut out)
                        .await
                }
            }
        }
        Command::Learn {
            command: LearnCommand::Sync { run },
        } => {
            let ctx =
                context::Context::load(&cli.config, cli.data_dir.as_deref(), cli.allow_same_model)
                    .await?;
            commands::learn_sync(&ctx, run.as_deref(), &mut out).await
        }
        Command::Report { run, check, json } => {
            let ctx =
                context::Context::load(&cli.config, cli.data_dir.as_deref(), cli.allow_same_model)
                    .await?;
            commands::report(&ctx, &run, check, json, &mut out).await
        }
        Command::Acceptance {
            command: AcceptanceCommand::Publish { run },
        } => {
            let ctx =
                context::Context::load(&cli.config, cli.data_dir.as_deref(), cli.allow_same_model)
                    .await?;
            commands::acceptance_publish(&ctx, &run, &mut out).await
        }
        Command::Estimate { run, json } => {
            let ctx =
                context::Context::load(&cli.config, cli.data_dir.as_deref(), cli.allow_same_model)
                    .await?;
            commands::estimate_cmd(&ctx, &run, json, &mut out).await
        }
        Command::Verify { run } => {
            let ctx =
                context::Context::load(&cli.config, cli.data_dir.as_deref(), cli.allow_same_model)
                    .await?;
            commands::verify(&ctx, run.as_deref(), &mut out).await
        }
        Command::Proof {
            command: ProofCommand::Run { run, finding },
        } => {
            let ctx =
                context::Context::load(&cli.config, cli.data_dir.as_deref(), cli.allow_same_model)
                    .await?;
            commands::proof_run(&ctx, &run, &finding, &mut out).await
        }
        Command::Hook { action } => match action {
            HookCommand::Install { repo, force } => commands::hook_install(&repo, force, &mut out),
            HookCommand::Uninstall { repo } => commands::hook_uninstall(&repo, &mut out),
        },
        Command::Doctor { repo, component } => {
            let ctx =
                context::Context::load(&cli.config, cli.data_dir.as_deref(), cli.allow_same_model)
                    .await?;
            commands::doctor(&ctx, &repo, component.as_deref(), &mut out).await
        }
        Command::Perf { base, head, repo } => {
            let ctx =
                context::Context::load(&cli.config, cli.data_dir.as_deref(), cli.allow_same_model)
                    .await?;
            commands::perf(&ctx, &repo, &base, &head, &mut out).await
        }
        Command::ProveComments { run, authors } => {
            let ctx =
                context::Context::load(&cli.config, cli.data_dir.as_deref(), cli.allow_same_model)
                    .await?;
            commands::prove_comments(&ctx, &run, &authors, &mut out).await
        }
        Command::Evidence {
            run,
            out: dir,
            key_env,
        } => {
            let ctx =
                context::Context::load(&cli.config, cli.data_dir.as_deref(), cli.allow_same_model)
                    .await?;
            commands::evidence(&ctx, &run, &dir, &key_env, &mut out).await
        }
        Command::Attest { command } => match command {
            AttestCommand::Keygen => {
                let (private, public) = attestmr_forge::attest::keygen();
                writeln!(out, "ATTESTMR_SIGNING_KEY={private}\npublic key: {public}")?;
                Ok(())
            }
            AttestCommand::Create {
                run,
                key_env,
                out: path,
            } => {
                let ctx = context::Context::load(
                    &cli.config,
                    cli.data_dir.as_deref(),
                    cli.allow_same_model,
                )
                .await?;
                commands::attest(&ctx, &run, &key_env, path.as_deref(), &mut out).await
            }
            AttestCommand::Verify { file, public_key } => {
                commands::attest_verify(&file, &public_key, &mut out)
            }
        },
        Command::Incidents { command } => {
            let ctx =
                context::Context::load(&cli.config, cli.data_dir.as_deref(), cli.allow_same_model)
                    .await?;
            match command {
                IncidentsCommand::Add {
                    repo,
                    id,
                    title,
                    url,
                    at,
                } => {
                    let mut frames = Vec::new();
                    for a in &at {
                        let (file, line) =
                            anyhow::Context::context(a.rsplit_once(':'), "--at takes file:line")?;
                        frames.push((
                            file.to_owned(),
                            anyhow::Context::context(line.parse::<u32>(), "--at takes file:line")?,
                        ));
                    }
                    commands::incident_add(&ctx, &repo, &id, &title, url, frames, &mut out).await
                }
                IncidentsCommand::Sentry {
                    repo,
                    base_url,
                    org,
                    project,
                    token_env,
                    period,
                } => {
                    commands::incidents_sentry(
                        &ctx,
                        &repo,
                        &commands::SentrySource {
                            base_url,
                            org,
                            project,
                            token_env,
                            period,
                        },
                        &mut out,
                    )
                    .await
                }
            }
        }
        Command::Equivalence {
            base,
            head,
            repo,
            inputs,
            json,
        } => {
            let ctx =
                context::Context::load(&cli.config, cli.data_dir.as_deref(), cli.allow_same_model)
                    .await?;
            commands::equivalence(&ctx, &repo, &base, &head, inputs, json, &mut out).await
        }
        Command::Backtest {
            repo,
            branch,
            last,
            window_days,
            json,
        } => {
            let ctx =
                context::Context::load(&cli.config, cli.data_dir.as_deref(), cli.allow_same_model)
                    .await?;
            commands::backtest(&ctx, &repo, &branch, last, window_days, json, &mut out)
        }
        Command::Check { base, head, repo } => {
            let ctx =
                context::Context::load(&cli.config, cli.data_dir.as_deref(), cli.allow_same_model)
                    .await?;
            commands::check(&ctx, &repo, &base, &head, &mut out)
        }
        Command::Review {
            base,
            head,
            repo,
            title,
            description,
            description_file,
            mr,
            check,
        } => {
            let ctx =
                context::Context::load(&cli.config, cli.data_dir.as_deref(), cli.allow_same_model)
                    .await?;
            let description = match description_file {
                Some(p) if p.as_os_str() == "-" => {
                    let mut s = String::new();
                    std::io::Read::read_to_string(&mut std::io::stdin(), &mut s)?;
                    s
                }
                Some(p) => std::fs::read_to_string(&p)
                    .map_err(|e| anyhow::anyhow!("description file {}: {e}", p.display()))?,
                None => description,
            };
            commands::review(
                &ctx,
                commands::ReviewArgs {
                    repo,
                    base,
                    head,
                    title,
                    description,
                    mr,
                    check,
                },
                &mut out,
            )
            .await
            .map(|_| ())
        }
        Command::Risk { base, head, repo } => {
            let ctx =
                context::Context::load(&cli.config, cli.data_dir.as_deref(), cli.allow_same_model)
                    .await?;
            commands::risk(&ctx, &repo, &base, &head, &mut out)
        }
        Command::Memory {
            command: MemoryCommand::Index { repo },
        } => {
            let ctx =
                context::Context::load(&cli.config, cli.data_dir.as_deref(), cli.allow_same_model)
                    .await?;
            commands::memory_index(&ctx, &repo, &mut out).await
        }
        Command::Security {
            command: SecurityCommand::RefreshPopular { limit },
        } => {
            let ctx =
                context::Context::load(&cli.config, cli.data_dir.as_deref(), cli.allow_same_model)
                    .await?;
            for (eco, n) in attestmr_security::popular::refresh(&ctx.data_dir, limit).await? {
                writeln!(out, "{eco}: {n} names")?;
            }
            Ok(())
        }
        Command::Comment { run, author, body } => {
            let ctx =
                context::Context::load(&cli.config, cli.data_dir.as_deref(), cli.allow_same_model)
                    .await?;
            commands::comment(&ctx, &run, &author, &body, &mut out).await
        }
        Command::Events { id, json, kind } => {
            let ctx =
                context::Context::load(&cli.config, cli.data_dir.as_deref(), cli.allow_same_model)
                    .await?;
            commands::events(&ctx, &id, json, kind.as_deref(), &mut out).await
        }
    }
}
