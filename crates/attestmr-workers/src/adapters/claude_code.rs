//! Claude Code in headless print mode (`claude -p`).
//!
//! `--bare` skips hooks, plugins and CLAUDE.md discovery, so instructions
//! planted in the repository (which is untrusted) are not loaded as
//! configuration; auth is then strictly ANTHROPIC_API_KEY. With
//! `auth = "subscription"` bare mode cannot be used (it ignores subscription
//! tokens), so safe mode, user-only settings, no hooks, no MCP servers, no
//! commands, no subagents and no CLAUDE.md are requested explicitly instead. Tools are limited
//! to file editing and shell with `--tools`, pre-approved with
//! `--allowedTools` under `dontAsk`, and anything else that would prompt is
//! denied by `--permission-prompts none`. The sandbox, not the agent's own
//! permission system, is the security boundary.

use serde_json::Value;

use std::collections::BTreeMap;

use attestmr_core::config::AgentAuth;

use crate::worker::{AgentReport, CoderWorker, Invocation, InvocationContext, TASK_DIR};

pub struct ClaudeCode;

const TOOLS: &str = "Read,Edit,Write,Glob,Grep,Bash";

impl CoderWorker for ClaudeCode {
    fn name(&self) -> &'static str {
        "claude_code"
    }

    fn invocation(&self, ctx: &InvocationContext) -> Invocation {
        let subscription = ctx.agent.auth == AgentAuth::Subscription;
        let mut argv: Vec<String> = vec!["claude".into()];
        if subscription {
            // Bare mode ignores subscription tokens, so the repository's own
            // Claude Code configuration is switched off piece by piece instead:
            // it is untrusted input, and in -p mode hooks and MCP servers
            // would otherwise run without a prompt.
            argv.extend(
                [
                    "--safe-mode",
                    "--setting-sources",
                    "user",
                    "--settings",
                    r#"{"disableAllHooks":true}"#,
                    "--strict-mcp-config",
                    "--mcp-config",
                    r#"{"mcpServers":{}}"#,
                    "--disable-slash-commands",
                ]
                .map(String::from),
            );
        } else {
            argv.push("--bare".into());
        }
        argv.extend(
            [
                "-p",
                ctx.prompt,
                "--output-format",
                "stream-json",
                "--verbose",
                "--no-session-persistence",
                "--permission-mode",
                "dontAsk",
                "--permission-prompts",
                "none",
                "--tools",
                TOOLS,
                "--allowedTools",
                TOOLS,
                // Repository-defined subagents have no flag of their own; denying
                // the Agent tool covers them.
                "--disallowedTools",
                "mcp__*",
                "Agent",
                "--add-dir",
                TASK_DIR,
            ]
            .map(String::from),
        );
        if let Some(m) = &ctx.agent.model {
            argv.extend(["--model".into(), m.clone()]);
        }
        if let Some(t) = ctx.agent.max_turns {
            argv.extend(["--max-turns".into(), t.to_string()]);
        }
        if let Some(b) = ctx.agent.max_budget_usd {
            argv.extend(["--max-budget-usd".into(), format!("{b}")]);
        }
        let mut env: BTreeMap<String, String> = [
            ("CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC", "1"),
            ("DISABLE_TELEMETRY", "1"),
            ("DISABLE_AUTOUPDATER", "1"),
        ]
        .map(|(k, v)| (k.to_owned(), v.to_owned()))
        .into();
        if subscription {
            env.insert("CLAUDE_CODE_DISABLE_CLAUDE_MDS".into(), "1".into());
            env.insert("CLAUDE_CODE_DISABLE_AUTO_MEMORY".into(), "1".into());
        }
        Invocation {
            argv,
            env,
            home_files: Vec::new(),
            // Claude Code reads a subscription token only under this name.
            credential_name: subscription.then(|| "CLAUDE_CODE_OAUTH_TOKEN".to_owned()),
        }
    }

    fn parse_output(&self, stdout: &str) -> AgentReport {
        let Some(result) = stdout
            .lines()
            .rev()
            .filter_map(|l| serde_json::from_str::<Value>(l.trim()).ok())
            .find(|v| v.get("type").and_then(Value::as_str) == Some("result"))
        else {
            return AgentReport {
                error: Some("the agent produced no result message".into()),
                ..AgentReport::default()
            };
        };
        let subtype = result.get("subtype").and_then(Value::as_str).unwrap_or("");
        let is_error = result
            .get("is_error")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let error = (is_error || subtype != "success").then(|| {
            let detail: Vec<String> = result
                .get("errors")
                .and_then(Value::as_array)
                .map(|a| {
                    a.iter()
                        .filter_map(|e| e.as_str().map(String::from))
                        .collect()
                })
                .unwrap_or_default();
            if detail.is_empty() {
                // A failed login ends with subtype "success" and is_error set;
                // the reason is only in the result text or the retries before it.
                let text = result
                    .get("result")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|t| !t.is_empty())
                    .map(|t| t.chars().take(300).collect::<String>());
                let retried = stdout
                    .lines()
                    .filter_map(|l| serde_json::from_str::<Value>(l.trim()).ok())
                    .rfind(|v| v.get("subtype").and_then(Value::as_str) == Some("api_retry"))
                    .and_then(|v| v.get("error").and_then(Value::as_str).map(String::from));
                match text.or(retried) {
                    Some(reason) if subtype == "success" => reason,
                    Some(reason) => format!("{subtype}: {reason}"),
                    None => subtype.to_owned(),
                }
            } else {
                format!("{subtype}: {}", detail.join("; "))
            }
        });
        AgentReport {
            cost_usd: result.get("total_cost_usd").and_then(Value::as_f64),
            turns: result
                .get("num_turns")
                .and_then(Value::as_u64)
                .and_then(|n| u32::try_from(n).ok()),
            error,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use attestmr_core::config::{AgentConfig, AgentKind};

    fn agent() -> AgentConfig {
        AgentConfig {
            kind: AgentKind::ClaudeCode,
            image: "i".into(),
            model: Some("claude-opus-5-5".into()),
            api_key_env: Some("ANTHROPIC_API_KEY".into()),
            endpoints: vec!["api.anthropic.com".into()],
            timeout_secs: 60,
            max_turns: Some(80),
            max_budget_usd: Some(7.5),
            command: vec![],
            codex_sandbox: None,
            auth: Default::default(),
            opencode_config: None,
        }
    }

    #[test]
    fn command_line_snapshot() {
        let inv = ClaudeCode.invocation(&InvocationContext {
            agent: &agent(),
            prompt: "Do the task.",
        });
        assert_eq!(
            inv.argv.join(" "),
            "claude --bare -p Do the task. --output-format stream-json --verbose --no-session-persistence \
             --permission-mode dontAsk --permission-prompts none --tools Read,Edit,Write,Glob,Grep,Bash \
             --allowedTools Read,Edit,Write,Glob,Grep,Bash --disallowedTools mcp__* Agent --add-dir /task \
             --model claude-opus-5-5 --max-turns 80 --max-budget-usd 7.5"
        );
        assert_eq!(inv.env["CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC"], "1");
        assert!(!inv
            .argv
            .iter()
            .any(|a| a.contains("dangerously") || a == "bypassPermissions"));
    }

    #[test]
    fn reads_the_last_result_message() {
        let out = r#"{"type":"system","subtype":"init"}
{"type":"assistant","message":{}}
{"type":"result","subtype":"success","is_error":false,"num_turns":12,"total_cost_usd":0.4321,"result":"done"}
{"type":"system","subtype":"task_notification"}"#;
        let r = ClaudeCode.parse_output(out);
        assert_eq!(
            (r.cost_usd, r.turns, r.error),
            (Some(0.4321), Some(12), None)
        );
        let failed = ClaudeCode.parse_output(r#"{"type":"result","subtype":"error_max_turns","is_error":true,"num_turns":80,"total_cost_usd":3.0,"errors":["turn limit"]}"#);
        assert_eq!(failed.error.as_deref(), Some("error_max_turns: turn limit"));
        assert!(ClaudeCode.parse_output("not json").error.is_some());
        let login = ClaudeCode.parse_output(
            r#"{"type":"system","subtype":"api_retry","error_status":401,"error":"authentication_failed"}
{"type":"result","subtype":"success","is_error":true,"num_turns":1,"total_cost_usd":0,"result":"Invalid bearer token"}"#,
        );
        assert_eq!(login.error.as_deref(), Some("Invalid bearer token"));
        let retried = ClaudeCode.parse_output(
            r#"{"type":"system","subtype":"api_retry","error_status":401,"error":"authentication_failed"}
{"type":"result","subtype":"success","is_error":true,"num_turns":1}"#,
        );
        assert_eq!(retried.error.as_deref(), Some("authentication_failed"));
    }

    #[test]
    fn subscription_mode_keeps_repository_configuration_out() {
        let mut a = agent();
        a.auth = AgentAuth::Subscription;
        a.api_key_env = None;
        let inv = ClaudeCode.invocation(&InvocationContext {
            agent: &a,
            prompt: "Do the task.",
        });
        let line = inv.argv.join(" ");
        assert!(
            !line.contains("--bare"),
            "bare mode ignores subscription tokens"
        );
        for flag in [
            "--safe-mode",
            "--setting-sources user",
            "--strict-mcp-config",
            r#"--mcp-config {"mcpServers":{}}"#,
            r#"--settings {"disableAllHooks":true}"#,
            "--disable-slash-commands",
            "--disallowedTools mcp__* Agent",
        ] {
            assert!(line.contains(flag), "missing {flag}: {line}");
        }
        assert_eq!(
            inv.env
                .get("CLAUDE_CODE_DISABLE_CLAUDE_MDS")
                .map(String::as_str),
            Some("1")
        );
        assert_eq!(
            inv.env
                .get("CLAUDE_CODE_DISABLE_AUTO_MEMORY")
                .map(String::as_str),
            Some("1")
        );
        assert_eq!(
            inv.credential_name.as_deref(),
            Some("CLAUDE_CODE_OAUTH_TOKEN")
        );
        assert_eq!(
            a.credential_env().as_deref(),
            Some("CLAUDE_CODE_OAUTH_TOKEN")
        );
        assert!(!inv.env.contains_key("ANTHROPIC_API_KEY"));
    }
}
