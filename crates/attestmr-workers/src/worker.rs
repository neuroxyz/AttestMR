//! The worker trait and the runner that executes an adapter in the sandbox.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use attestmr_core::config::{AgentConfig, SandboxConfig};
use attestmr_core::Redactor;
use attestmr_sandbox::{Limits, Mount, Network, Sandbox, SandboxSpec};
use serde::{Deserialize, Serialize};

use crate::error::WorkerError;
use crate::task::Task;
use crate::worktree::{Change, Worktree};

/// Where things are inside the agent's container.
pub const TASK_DIR: &str = "/task";
pub const TASK_FILE: &str = "/task/TASK.md";
pub const AGENT_HOME: &str = "/home/agent";
const TRANSCRIPT_LIMIT: usize = 16 * 1024 * 1024;

/// What an adapter needs to build its command line.
pub struct InvocationContext<'a> {
    pub agent: &'a AgentConfig,
    pub prompt: &'a str,
}

/// How to start the agent.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Invocation {
    pub argv: Vec<String>,
    /// Non-secret environment.
    pub env: BTreeMap<String, String>,
    /// Files written into the agent's home directory before it starts (relative path, content).
    pub home_files: Vec<(String, String)>,
    /// Name the credential gets inside the sandbox; the host variable's own
    /// name when unset.
    pub credential_name: Option<String>,
}

/// What an adapter could read from the agent's output.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct AgentReport {
    pub cost_usd: Option<f64>,
    pub turns: Option<u32>,
    pub error: Option<String>,
}

/// An adapter for one agent CLI. Adapters only describe how to call the tool
/// and read its output; running, isolation and guardrails are shared.
pub trait CoderWorker: Send + Sync {
    fn name(&self) -> &'static str;
    fn invocation(&self, ctx: &InvocationContext) -> Invocation;
    fn parse_output(&self, _stdout: &str) -> AgentReport {
        AgentReport::default()
    }
}

/// The one instruction given on the command line; everything else is in TASK.md.
pub const PROMPT: &str =
    "Your task is described in /task/TASK.md. Read it and implement it in the current directory, \
following its rules. Do not modify .git and do not commit.";

#[derive(Debug, Clone)]
pub struct Prepared {
    pub worktree: Worktree,
    pub scratch: PathBuf,
    pub attempt: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WorkerResult {
    pub exit: Option<i32>,
    pub timed_out: bool,
    /// In the data directory, never in the repository.
    pub transcript_path: PathBuf,
    pub changed_files: Vec<Change>,
    pub cost_estimate: Option<f64>,
    pub report: AgentReport,
}

pub struct Worker {
    pub adapter: Arc<dyn CoderWorker>,
    pub agent: AgentConfig,
    pub sandbox: Arc<dyn Sandbox>,
    pub sandbox_config: SandboxConfig,
    pub redactor: Redactor,
    /// `<data_dir>/transcripts/<run-id>`.
    pub transcripts_dir: PathBuf,
}

impl Worker {
    /// Writes TASK.md into a scratch directory outside the repository.
    pub fn prepare(
        &self,
        worktree: &Worktree,
        task: &Task,
        scratch: &Path,
    ) -> Result<Prepared, WorkerError> {
        if scratch.starts_with(&worktree.path) || scratch.starts_with(&worktree.repo) {
            return Err(WorkerError::Config(
                "the task directory must be outside the repository".into(),
            ));
        }
        let task_dir = scratch.join("task");
        let home = scratch.join("home");
        std::fs::create_dir_all(&task_dir)?;
        std::fs::create_dir_all(&home)?;
        std::fs::write(task_dir.join("TASK.md"), task.render())?;
        Ok(Prepared {
            worktree: worktree.clone(),
            scratch: scratch.to_owned(),
            attempt: task.attempt,
        })
    }

    pub async fn run(&self, prepared: &Prepared) -> Result<WorkerResult, WorkerError> {
        let inv = self.adapter.invocation(&InvocationContext {
            agent: &self.agent,
            prompt: PROMPT,
        });
        let home = prepared.scratch.join("home");
        for (rel, content) in &inv.home_files {
            let p = home.join(rel);
            if let Some(parent) = p.parent() {
                std::fs::create_dir_all(parent)?;
            }
            std::fs::write(p, content)?;
        }
        let mut env = inv.env.clone();
        env.insert("HOME".into(), AGENT_HOME.into());
        // The key exists in the sandbox for this step only, and never in argv.
        if let Some(var) = &self.agent.credential_env() {
            let key = std::env::var(var)
                .ok()
                .filter(|k| !k.is_empty())
                .ok_or_else(|| {
                    WorkerError::Config(format!(
                        "{var} is not set; the {} agent needs it",
                        self.adapter.name()
                    ))
                })?;
            self.redactor.register(key.clone());
            env.insert(
                inv.credential_name.clone().unwrap_or_else(|| var.clone()),
                key,
            );
        }
        let mut hosts = self.agent.endpoints.clone();
        let network = if hosts.is_empty() {
            Network::Off
        } else {
            hosts.extend(self.sandbox_config.registries.iter().cloned());
            hosts.sort();
            hosts.dedup();
            Network::Registries(hosts)
        };
        let spec = SandboxSpec {
            image: self.agent.image.clone(),
            command: inv.argv.clone(),
            workdir: prepared.worktree.path.clone(),
            env,
            network,
            limits: Limits {
                timeout: Duration::from_secs(self.agent.timeout_secs),
                ..Limits::from_config(&self.sandbox_config)
            },
            output_limit: TRANSCRIPT_LIMIT,
            mounts: vec![
                Mount {
                    host: prepared.scratch.join("task"),
                    container: TASK_DIR.into(),
                    read_only: true,
                },
                Mount {
                    host: home,
                    container: AGENT_HOME.into(),
                    read_only: false,
                },
            ],
            docker: None,
        };
        let out = self.sandbox.run(&spec).await?;

        std::fs::create_dir_all(&self.transcripts_dir)?;
        let transcript_path = self
            .transcripts_dir
            .join(format!("attempt-{}.log", prepared.attempt));
        let transcript = self
            .redactor
            .redact_str(&format!("{}\n--- stderr ---\n{}", out.stdout, out.stderr));
        std::fs::write(&transcript_path, transcript)?;

        let report = self.adapter.parse_output(&out.stdout);
        let changed_files = prepared.worktree.changes().await?;
        Ok(WorkerResult {
            exit: out.exit_code,
            timed_out: out.timed_out,
            transcript_path,
            changed_files,
            cost_estimate: report.cost_usd,
            report,
        })
    }
}

/// Replaces `{task_file}`, `{workdir}`, `{model}` and `{prompt}` in a template argument.
pub fn fill(template: &str, agent: &AgentConfig, prompt: &str) -> String {
    template
        .replace("{task_file}", TASK_FILE)
        .replace("{workdir}", attestmr_sandbox::WORKDIR)
        .replace("{model}", agent.model.as_deref().unwrap_or(""))
        .replace("{prompt}", prompt)
}
