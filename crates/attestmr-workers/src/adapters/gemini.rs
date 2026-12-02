//! Google's Gemini CLI in headless mode (`gemini -p`).
//!
//! An untrusted folder makes the CLI drop to prompting for every tool call,
//! which in headless mode means it edits nothing, so the workspace is trusted
//! for the session. Trust also loads the repository's own `.gemini/`
//! configuration, which the change under review controls: MCP servers and
//! extensions are therefore turned off with flags, which take precedence
//! over every settings file, and hooks and skills by the system settings in
//! the agent image (docker/agents/gemini.Dockerfile), which merge last.

use serde_json::Value;

use crate::worker::{AgentReport, CoderWorker, Invocation, InvocationContext};

pub struct GeminiCli;

/// No server has this name, so the allowlist admits none.
const NO_MCP_SERVER: &str = "attestmr-none";

impl CoderWorker for GeminiCli {
    fn name(&self) -> &'static str {
        "gemini_cli"
    }

    fn invocation(&self, ctx: &InvocationContext) -> Invocation {
        let mut argv: Vec<String> = [
            "gemini",
            "--output-format",
            "json",
            "--approval-mode",
            "yolo",
            "--allowed-mcp-server-names",
            NO_MCP_SERVER,
            "--extensions",
            "none",
        ]
        .map(String::from)
        .to_vec();
        if let Some(m) = &ctx.agent.model {
            argv.extend(["--model".into(), m.clone()]);
        }
        argv.extend(["--prompt".into(), ctx.prompt.to_owned()]);
        let mut inv = Invocation {
            argv,
            credential_name: Some("GEMINI_API_KEY".into()),
            ..Invocation::default()
        };
        inv.env
            .insert("GEMINI_CLI_TRUST_WORKSPACE".into(), "true".into());
        if let Some(turns) = ctx.agent.max_turns {
            inv.home_files.push((
                ".gemini/settings.json".into(),
                serde_json::json!({ "model": { "maxSessionTurns": turns } }).to_string(),
            ));
        }
        inv
    }

    /// Model requests are counted as turns. The CLI reports tokens, not
    /// money, so cost is left to the pricing table.
    fn parse_output(&self, stdout: &str) -> AgentReport {
        // Pretty-printed JSON, possibly after other lines.
        let parsed = stdout
            .find('{')
            .zip(stdout.rfind('}'))
            .and_then(|(a, b)| serde_json::from_str::<Value>(&stdout[a..=b]).ok());
        let Some(out) = parsed else {
            return AgentReport {
                error: Some("the agent produced no JSON result".into()),
                ..AgentReport::default()
            };
        };
        let turns = out
            .pointer("/stats/models")
            .and_then(Value::as_object)
            .map(|models| {
                models
                    .values()
                    .filter_map(|m| m.pointer("/api/totalRequests").and_then(Value::as_u64))
                    .sum::<u64>() as u32
            });
        let error = out.get("error").map(|e| {
            let msg = e.get("message").and_then(Value::as_str).unwrap_or("error");
            msg.chars().take(500).collect()
        });
        AgentReport {
            cost_usd: None,
            turns,
            error,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use attestmr_core::config::{AgentConfig, AgentKind};

    fn agent(turns: Option<u32>) -> AgentConfig {
        AgentConfig {
            kind: AgentKind::GeminiCli,
            image: "i".into(),
            model: Some("gemini-model".into()),
            api_key_env: Some("GOOGLE_KEY".into()),
            endpoints: vec!["generativelanguage.googleapis.com".into()],
            timeout_secs: 60,
            max_turns: turns,
            max_budget_usd: None,
            command: vec![],
            codex_sandbox: None,
            auth: Default::default(),
            opencode_config: None,
        }
    }

    #[test]
    fn command_line_snapshot() {
        let inv = GeminiCli.invocation(&InvocationContext {
            agent: &agent(Some(40)),
            prompt: "Do the task.",
        });
        assert_eq!(
            inv.argv.join(" "),
            "gemini --output-format json --approval-mode yolo --allowed-mcp-server-names attestmr-none --extensions none --model gemini-model --prompt Do the task."
        );
        assert_eq!(inv.credential_name.as_deref(), Some("GEMINI_API_KEY"));
        assert_eq!(inv.env["GEMINI_CLI_TRUST_WORKSPACE"], "true");
        assert!(inv.home_files[0].1.contains("\"maxSessionTurns\":40"));
        assert!(GeminiCli
            .invocation(&InvocationContext {
                agent: &agent(None),
                prompt: "p"
            })
            .home_files
            .is_empty());
    }

    #[test]
    fn parses_requests_and_errors() {
        let ok = "YOLO mode is enabled.\n{\n  \"session_id\": \"s\",\n  \"response\": \"done\",\n  \"stats\": {\"models\": {\"a\": {\"api\": {\"totalRequests\": 5}}, \"b\": {\"api\": {\"totalRequests\": 2}}}}\n}\n";
        assert_eq!(
            GeminiCli.parse_output(ok),
            AgentReport {
                cost_usd: None,
                turns: Some(7),
                error: None
            }
        );
        let bad = "{\"session_id\": \"s\", \"error\": {\"type\": \"Error\", \"message\": \"Quota exceeded\", \"code\": 1}}";
        assert_eq!(
            GeminiCli.parse_output(bad).error.as_deref(),
            Some("Quota exceeded")
        );
        assert!(GeminiCli.parse_output("not json").error.is_some());
    }
}
