//! OpenAI Codex CLI in non-interactive mode (`codex exec`).
//!
//! Only flags documented for `codex exec` are used. `--ephemeral` keeps
//! session files off disk, `--json` gives JSONL events for the transcript,
//! and `--skip-git-repo-check` is needed because the worktree's git metadata
//! is not mounted. Codex's own `--sandbox` level is configurable because its
//! OS sandbox may not be available inside a container; AttestMR's container
//! is the boundary either way.

use serde_json::Value;

use crate::worker::{AgentReport, CoderWorker, Invocation, InvocationContext};

pub struct Codex;

/// Codex's sandbox level when the config sets none.
pub const DEFAULT_SANDBOX: &str = "workspace-write";

impl CoderWorker for Codex {
    fn name(&self) -> &'static str {
        "codex"
    }

    fn invocation(&self, ctx: &InvocationContext) -> Invocation {
        let sandbox = ctx
            .agent
            .codex_sandbox
            .clone()
            .unwrap_or_else(|| DEFAULT_SANDBOX.to_owned());
        let mut argv: Vec<String> = [
            "codex",
            "exec",
            "--json",
            "--ephemeral",
            "--skip-git-repo-check",
            "-C",
            attestmr_sandbox::WORKDIR,
            "--sandbox",
        ]
        .map(String::from)
        .to_vec();
        argv.push(sandbox);
        if let Some(m) = &ctx.agent.model {
            argv.extend(["-m".into(), m.clone()]);
        }
        argv.push(ctx.prompt.to_owned());
        Invocation {
            argv,
            ..Invocation::default()
        }
    }

    /// Counts completed turns and reports `turn.failed` / `error` events.
    /// Codex reports tokens, not money, so cost is left to the pricing table.
    fn parse_output(&self, stdout: &str) -> AgentReport {
        let mut turns = 0u32;
        let mut error = None;
        for v in stdout
            .lines()
            .filter_map(|l| serde_json::from_str::<Value>(l.trim()).ok())
        {
            match v.get("type").and_then(Value::as_str) {
                Some("turn.completed") => turns += 1,
                Some("turn.failed") | Some("error") => {
                    let text = v.to_string();
                    error = Some(text.chars().take(500).collect());
                }
                _ => {}
            }
        }
        AgentReport {
            cost_usd: None,
            turns: Some(turns),
            error,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use attestmr_core::config::{AgentConfig, AgentKind};

    fn agent(sandbox: Option<&str>) -> AgentConfig {
        AgentConfig {
            kind: AgentKind::Codex,
            image: "i".into(),
            model: Some("model-y".into()),
            api_key_env: Some("CODEX_API_KEY".into()),
            endpoints: vec!["api.openai.com".into()],
            timeout_secs: 60,
            max_turns: None,
            max_budget_usd: None,
            command: vec![],
            codex_sandbox: sandbox.map(String::from),
            auth: Default::default(),
            opencode_config: None,
        }
    }

    #[test]
    fn command_line_snapshot() {
        let inv = Codex.invocation(&InvocationContext {
            agent: &agent(None),
            prompt: "Do the task.",
        });
        assert_eq!(
            inv.argv.join(" "),
            "codex exec --json --ephemeral --skip-git-repo-check -C /work --sandbox workspace-write -m model-y Do the task."
        );
        let custom = Codex.invocation(&InvocationContext {
            agent: &agent(Some("danger-full-access")),
            prompt: "p",
        });
        assert!(custom
            .argv
            .join(" ")
            .contains("--sandbox danger-full-access"));
    }

    #[test]
    fn parses_turns_and_failures() {
        let ok = "{\"type\":\"thread.started\",\"thread_id\":\"t\"}\n{\"type\":\"turn.completed\",\"usage\":{\"input_tokens\":10}}\n";
        assert_eq!(
            Codex.parse_output(ok),
            AgentReport {
                cost_usd: None,
                turns: Some(1),
                error: None
            }
        );
        let bad = "{\"type\":\"turn.failed\",\"error\":{\"message\":\"quota\"}}";
        assert!(Codex.parse_output(bad).error.unwrap().contains("quota"));
    }
}
