//! OpenCode in non-interactive mode (`opencode run`).
//!
//! The documented surface is small: `opencode run "<prompt>"` plus a config
//! file. AttestMR writes the global config (`~/.config/opencode/opencode.json`)
//! into the agent's home: the model in `provider/model` form, updates off,
//! and V2 `permissions` rules. Rules allow work inside the sandbox and deny web
//! access; nothing is left at `ask`, because nobody is there to answer.
//! OpenCode documents no machine-readable output for `run`, so the transcript
//! is plain text and no cost is reported.

use serde_json::json;

use crate::worker::{CoderWorker, Invocation, InvocationContext};

pub struct OpenCode;

pub const CONFIG_PATH: &str = ".config/opencode/opencode.json";

impl CoderWorker for OpenCode {
    fn name(&self) -> &'static str {
        "opencode"
    }

    fn invocation(&self, ctx: &InvocationContext) -> Invocation {
        let mut config = json!({
            "update": "disable",
            "permissions": [
                { "action": "*", "resource": "*", "effect": "allow" },
                { "action": "webfetch", "resource": "*", "effect": "deny" },
                { "action": "websearch", "resource": "*", "effect": "deny" }
            ]
        });
        if let Some(m) = &ctx.agent.model {
            config["model"] = json!(m);
        }
        Invocation {
            argv: vec!["opencode".into(), "run".into(), ctx.prompt.to_owned()],
            env: Default::default(),
            home_files: vec![(
                CONFIG_PATH.to_owned(),
                serde_json::to_string_pretty(&config).unwrap_or_default(),
            )],
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use attestmr_core::config::{AgentConfig, AgentKind};

    #[test]
    fn command_line_and_config_snapshot() {
        let agent = AgentConfig {
            kind: AgentKind::Opencode,
            image: "i".into(),
            model: Some("anthropic/claude-sonnet-5-5".into()),
            api_key_env: Some("ANTHROPIC_API_KEY".into()),
            endpoints: vec!["api.anthropic.com".into()],
            timeout_secs: 60,
            max_turns: None,
            max_budget_usd: None,
            command: vec![],
            codex_sandbox: None,
        };
        let inv = OpenCode.invocation(&InvocationContext {
            agent: &agent,
            prompt: "Do the task.",
        });
        assert_eq!(inv.argv, vec!["opencode", "run", "Do the task."]);
        let (path, content) = &inv.home_files[0];
        assert_eq!(path, ".config/opencode/opencode.json");
        let v: serde_json::Value = serde_json::from_str(content).unwrap();
        assert_eq!(v["model"], "anthropic/claude-sonnet-5-5");
        assert_eq!(v["update"], "disable");
        let effects: Vec<&str> = v["permissions"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| r["effect"].as_str().unwrap())
            .collect();
        assert!(
            !effects.contains(&"ask"),
            "nobody can answer prompts headless"
        );
        assert_eq!(v["permissions"][1]["action"], "webfetch");
    }
}
