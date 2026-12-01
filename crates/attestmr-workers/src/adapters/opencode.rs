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
        // User settings (providers for local or custom endpoints) go in first;
        // the safety rules above are kept whatever they say.
        if let Some(serde_json::Value::Object(extra)) = &ctx.agent.opencode_config {
            for (k, v) in extra {
                if !matches!(
                    k.as_str(),
                    "permissions" | "permission" | "update" | "autoupdate"
                ) {
                    config[k] = v.clone();
                }
            }
        }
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
            credential_name: None,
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
            auth: Default::default(),
            opencode_config: None,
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

    #[test]
    fn extra_config_adds_providers_but_not_permissions() {
        let mut agent = AgentConfig {
            kind: AgentKind::Opencode,
            image: "i".into(),
            model: Some("ollama/qwen3-coder:32b".into()),
            api_key_env: None,
            endpoints: vec!["host.docker.internal".into()],
            timeout_secs: 60,
            max_turns: None,
            max_budget_usd: None,
            command: vec![],
            codex_sandbox: None,
            auth: Default::default(),
            opencode_config: None,
        };
        agent.opencode_config = Some(json!({
            "provider": {"ollama": {"npm": "@ai-sdk/openai-compatible", "options": {"baseURL": "http://host.docker.internal:11434/v1"}}},
            "permissions": [{"action": "*", "resource": "*", "effect": "allow"}],
            "update": "enable"
        }));
        let inv = OpenCode.invocation(&InvocationContext {
            agent: &agent,
            prompt: "p",
        });
        let cfg: serde_json::Value = serde_json::from_str(&inv.home_files[0].1).unwrap();
        assert_eq!(
            cfg["provider"]["ollama"]["options"]["baseURL"],
            "http://host.docker.internal:11434/v1"
        );
        assert_eq!(cfg["update"], "disable", "AttestMR's update setting stays");
        assert!(cfg["permissions"]
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r["action"] == "webfetch" && r["effect"] == "deny"));
        assert_eq!(cfg["model"], "ollama/qwen3-coder:32b");
    }
}
