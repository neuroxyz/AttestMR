//! Any agent CLI, configured as an argv template in `[workers.agents.<name>]
//! command`. Placeholders: `{task_file}`, `{workdir}`, `{model}`, `{prompt}`.
//! Each element stays one argument, so values are never re-split by a shell.

use crate::worker::{fill, CoderWorker, Invocation, InvocationContext};

pub struct GenericCommand;

impl CoderWorker for GenericCommand {
    fn name(&self) -> &'static str {
        "command"
    }

    fn invocation(&self, ctx: &InvocationContext) -> Invocation {
        Invocation {
            argv: ctx
                .agent
                .command
                .iter()
                .map(|t| fill(t, ctx.agent, ctx.prompt))
                .collect(),
            ..Invocation::default()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use attestmr_core::config::{AgentConfig, AgentKind};

    #[test]
    fn template_snapshot() {
        let agent = AgentConfig {
            kind: AgentKind::Command,
            image: "i".into(),
            model: Some("m-1".into()),
            api_key_env: None,
            endpoints: vec![],
            timeout_secs: 60,
            max_turns: None,
            max_budget_usd: None,
            command: vec![
                "my-agent".into(),
                "--task={task_file}".into(),
                "--cwd".into(),
                "{workdir}".into(),
                "--model".into(),
                "{model}".into(),
                "{prompt}".into(),
            ],
            codex_sandbox: None,
            auth: Default::default(),
            opencode_config: None,
        };
        let inv = GenericCommand.invocation(&InvocationContext {
            agent: &agent,
            prompt: "go; rm -rf /",
        });
        assert_eq!(
            inv.argv,
            vec![
                "my-agent",
                "--task=/task/TASK.md",
                "--cwd",
                "/work",
                "--model",
                "m-1",
                "go; rm -rf /"
            ]
        );
    }
}
