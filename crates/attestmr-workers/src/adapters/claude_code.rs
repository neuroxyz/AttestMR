//! Claude Code in headless print mode (`claude -p`).
//!
//! `--bare` skips hooks, plugins and CLAUDE.md discovery, so instructions
//! planted in the repository (which is untrusted) are not loaded as
//! configuration; auth is then strictly ANTHROPIC_API_KEY. Tools are limited
//! to file editing and shell with `--tools`, pre-approved with
//! `--allowedTools` under `dontAsk`, and anything else that would prompt is
//! denied by `--permission-prompts none`. The sandbox, not the agent's own
//! permission system, is the security boundary.

use serde_json::Value;

use crate::worker::{AgentReport, CoderWorker, Invocation, InvocationContext, TASK_DIR};

pub struct ClaudeCode;

const TOOLS: &str = "Read,Edit,Write,Glob,Grep,Bash";

impl CoderWorker for ClaudeCode {
    fn name(&self) -> &'static str {
        "claude_code"
    }

    fn invocation(&self, ctx: &InvocationContext) -> Invocation {
        // The prompt goes right after -p, before options that take variadic values.
        let mut argv: Vec<String> = [
            "claude",
            "--bare",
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
            "--disallowedTools",
            "mcp__*",
            "--add-dir",
            TASK_DIR,
        ]
        .map(String::from)
        .to_vec();
        if let Some(m) = &ctx.agent.model {
            argv.extend(["--model".into(), m.clone()]);
        }
        if let Some(t) = ctx.agent.max_turns {
            argv.extend(["--max-turns".into(), t.to_string()]);
        }
        if let Some(b) = ctx.agent.max_budget_usd {
            argv.extend(["--max-budget-usd".into(), format!("{b}")]);
        }
        let env = [
            ("CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC", "1"),
            ("DISABLE_TELEMETRY", "1"),
        ]
        .map(|(k, v)| (k.to_owned(), v.to_owned()))
        .into();
        Invocation {
            argv,
            env,
            home_files: Vec::new(),
        }
    }

    /// Reads the final `result` message of the stream. Other messages can
    /// follow it, so the last one with type "result" is used.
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
                subtype.to_owned()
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
             --allowedTools Read,Edit,Write,Glob,Grep,Bash --disallowedTools mcp__* --add-dir /task \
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
    }
}
