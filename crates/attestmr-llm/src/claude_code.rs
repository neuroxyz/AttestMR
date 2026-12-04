//! A provider that answers through the Claude Code CLI (`claude -p`), so the
//! review roles can run on a Claude subscription as well as on an API key.
//!
//! Prompts carry repository content, which is untrusted, so the CLI runs the
//! way every other model-facing tool does: in the sandbox, with network only
//! to the model endpoint through the egress proxy. It gets no tools at all
//! (`--tools ""`), so text in a prompt cannot make it read, write or run
//! anything; its working directory holds only the prompt files. The coding
//! system prompt is replaced with the role's own, and the user's Claude Code
//! configuration (hooks, MCP servers, commands, CLAUDE.md) is turned off.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use attestmr_core::config::{AgentAuth, ProviderConfig, SandboxConfig};
use attestmr_core::Redactor;
use attestmr_sandbox::{ContainerSandbox, Limits, Network, Sandbox, SandboxSpec};
use serde_json::Value;
use tokio::sync::OnceCell;

use crate::error::LlmError;
use crate::provider::LlmProvider;
use crate::types::{CompletionRequest, CompletionResponse, MessageRole, StopReason, Usage};

const PROMPT_FILE: &str = ".prompt.md";
const SYSTEM_FILE: &str = ".system.md";
const DEFAULT_SYSTEM: &str = "Answer the request below.";
/// Structured output takes one extra turn for its tool call.
const MAX_TURNS: &str = "3";
const OUTPUT_LIMIT: usize = 16 * 1024 * 1024;

pub fn default_image() -> String {
    format!(
        "ghcr.io/neuroxyz/attestmr-agent-claude:{}",
        env!("CARGO_PKG_VERSION")
    )
}

pub struct ClaudeCodeProvider {
    name: String,
    model: String,
    image: String,
    auth: AgentAuth,
    credential: String,
    base_url: Option<String>,
    max_output_tokens: u32,
    timeout: Duration,
    native_structured_output: bool,
    sandbox_config: SandboxConfig,
    redactor: Redactor,
    sandbox: OnceCell<Arc<dyn Sandbox>>,
}

impl ClaudeCodeProvider {
    pub fn from_config(
        name: &str,
        config: &ProviderConfig,
        credential: String,
        sandbox_config: &SandboxConfig,
        redactor: &Redactor,
    ) -> Self {
        let options = config.claude_code.clone().unwrap_or_default();
        Self {
            name: name.to_owned(),
            model: config.model.clone(),
            image: options.image.unwrap_or_else(default_image),
            auth: options.auth,
            credential,
            base_url: config.base_url.clone(),
            max_output_tokens: config.max_output_tokens,
            timeout: Duration::from_secs(config.timeout_secs),
            // The CLI enforces a schema itself, so it is on unless turned off.
            native_structured_output: true,
            sandbox_config: sandbox_config.clone(),
            redactor: redactor.clone(),
            sandbox: OnceCell::new(),
        }
    }

    /// Uses this sandbox instead of the container runtime; for tests.
    pub fn with_sandbox(self, sandbox: Arc<dyn Sandbox>) -> Self {
        let cell = OnceCell::new();
        let _ = cell.set(sandbox);
        Self {
            sandbox: cell,
            ..self
        }
    }

    async fn sandbox(&self) -> Result<Arc<dyn Sandbox>, LlmError> {
        self.sandbox
            .get_or_try_init(|| async {
                ContainerSandbox::from_config(&self.sandbox_config, self.redactor.clone())
                    .await
                    .map(|s| Arc::new(s) as Arc<dyn Sandbox>)
                    .map_err(|e| self.transport(format!("sandbox: {e}")))
            })
            .await
            .cloned()
    }

    fn transport(&self, message: String) -> LlmError {
        LlmError::Transport {
            provider: self.name.clone(),
            message,
        }
    }

    fn argv(&self, req: &CompletionRequest) -> Vec<String> {
        let mut args: Vec<String> = Vec::new();
        match self.auth {
            // Bare mode ignores subscription tokens, so each piece of local
            // configuration is turned off on its own instead.
            AgentAuth::Subscription => args.extend(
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
            ),
            AgentAuth::ApiKey => args.push("--bare".into()),
        }
        args.extend(
            [
                "-p",
                "--tools",
                "",
                "--output-format",
                "json",
                "--no-session-persistence",
                "--max-turns",
                MAX_TURNS,
                "--system-prompt-file",
            ]
            .map(String::from),
        );
        args.push(format!("/work/{SYSTEM_FILE}"));
        args.extend(["--model".into(), self.model.clone()]);
        if let Some(schema) = &req.json_schema {
            // The CLI cannot resolve the meta-schema URI the generator adds.
            let mut schema = schema.clone();
            if let Some(o) = schema.as_object_mut() {
                o.remove("$schema");
            }
            args.extend(["--json-schema".into(), schema.to_string()]);
        }
        // The prompt goes in on stdin: it can be far longer than one argument may be.
        let mut argv: Vec<String> = vec![
            "sh".into(),
            "-c".into(),
            format!("exec claude \"$@\" < /work/{PROMPT_FILE}"),
            "claude".into(),
        ];
        argv.extend(args);
        argv
    }

    fn env(&self, req: &CompletionRequest) -> BTreeMap<String, String> {
        let mut env: BTreeMap<String, String> = [
            ("HOME", "/tmp"),
            ("CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC", "1"),
            ("DISABLE_TELEMETRY", "1"),
            ("DISABLE_AUTOUPDATER", "1"),
            ("CLAUDE_CODE_DISABLE_CLAUDE_MDS", "1"),
            ("CLAUDE_CODE_DISABLE_AUTO_MEMORY", "1"),
        ]
        .map(|(k, v)| (k.to_owned(), v.to_owned()))
        .into();
        let limit = req.max_output_tokens.unwrap_or(self.max_output_tokens);
        env.insert("CLAUDE_CODE_MAX_OUTPUT_TOKENS".into(), limit.to_string());
        let var = match self.auth {
            AgentAuth::ApiKey => "ANTHROPIC_API_KEY",
            AgentAuth::Subscription => "CLAUDE_CODE_OAUTH_TOKEN",
        };
        env.insert(var.into(), self.credential.clone());
        if let Some(url) = &self.base_url {
            env.insert("ANTHROPIC_BASE_URL".into(), url.clone());
        }
        env
    }

    fn host(&self) -> String {
        self.base_url
            .as_deref()
            .and_then(|u| u.split("://").nth(1))
            .and_then(|rest| rest.split(['/', ':']).next())
            .filter(|h| !h.is_empty())
            .unwrap_or("api.anthropic.com")
            .to_owned()
    }

    fn parse(&self, stdout: &str, stderr: &str) -> Result<CompletionResponse, LlmError> {
        let result = serde_json::from_str::<Value>(stdout.trim())
            .ok()
            .filter(|v| v.get("type").and_then(Value::as_str) == Some("result"))
            .or_else(|| {
                stdout
                    .lines()
                    .rev()
                    .filter_map(|l| serde_json::from_str::<Value>(l.trim()).ok())
                    .find(|v| v.get("type").and_then(Value::as_str) == Some("result"))
            });
        let Some(result) = result else {
            let tail: String = stderr
                .trim()
                .chars()
                .rev()
                .take(500)
                .collect::<Vec<_>>()
                .into_iter()
                .rev()
                .collect();
            return Err(self.transport(format!("the CLI gave no result: {tail}")));
        };
        let text = result
            .get("result")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        if result.get("is_error").and_then(Value::as_bool) == Some(true)
            || result.get("subtype").and_then(Value::as_str) != Some("success")
        {
            let message: String = text.chars().take(500).collect();
            if message.to_lowercase().contains("prompt is too long") {
                return Err(LlmError::ContextExceeded {
                    provider: self.name.clone(),
                });
            }
            if let Some(status) = result
                .get("api_error_status")
                .and_then(Value::as_u64)
                .and_then(|s| u16::try_from(s).ok())
            {
                return Err(LlmError::Http {
                    provider: self.name.clone(),
                    status,
                    kind: "claude_code".into(),
                    message,
                });
            }
            let subtype = result
                .get("subtype")
                .and_then(Value::as_str)
                .unwrap_or("error");
            return Err(LlmError::Decode {
                provider: self.name.clone(),
                message: format!("{subtype}: {message}"),
            });
        }
        let text = match result.get("structured_output") {
            Some(v) if !v.is_null() => v.to_string(),
            _ => text,
        };
        let u = result.get("usage");
        let n = |k: &str| {
            u.and_then(|u| u.get(k))
                .and_then(Value::as_u64)
                .unwrap_or(0)
        };
        let model = result
            .get("modelUsage")
            .and_then(Value::as_object)
            .and_then(|m| m.keys().next().cloned())
            .unwrap_or_else(|| self.model.clone());
        let stop = match result.get("stop_reason").and_then(Value::as_str) {
            Some("max_tokens") => StopReason::MaxTokens,
            _ => StopReason::EndTurn,
        };
        Ok(CompletionResponse {
            text,
            usage: Usage {
                input_tokens: n("input_tokens"),
                output_tokens: n("output_tokens"),
                cache_read_tokens: n("cache_read_input_tokens"),
                cache_write_tokens: n("cache_creation_input_tokens"),
            },
            model,
            stop,
            reported_cost_usd: result.get("total_cost_usd").and_then(Value::as_f64),
        })
    }
}

/// The conversation as one prompt: the CLI takes a single message, and
/// structured-output retries add the earlier answer and the correction.
fn render(req: &CompletionRequest) -> String {
    if let [only] = req.messages.as_slice() {
        return only.content.clone();
    }
    let mut out = String::new();
    for m in &req.messages {
        out.push_str(match m.role {
            MessageRole::User => "## Request\n\n",
            MessageRole::Assistant => "## Your earlier answer\n\n",
        });
        out.push_str(&m.content);
        out.push_str("\n\n");
    }
    out
}

#[async_trait]
impl LlmProvider for ClaudeCodeProvider {
    fn name(&self) -> &str {
        &self.name
    }

    fn model(&self) -> &str {
        &self.model
    }

    fn native_structured_output(&self) -> bool {
        self.native_structured_output
    }

    fn default_max_output_tokens(&self) -> u32 {
        self.max_output_tokens
    }

    async fn complete(&self, req: &CompletionRequest) -> Result<CompletionResponse, LlmError> {
        let dir = tempfile::tempdir().map_err(|e| self.transport(e.to_string()))?;
        let system = req
            .system
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(DEFAULT_SYSTEM);
        std::fs::write(dir.path().join(SYSTEM_FILE), system)
            .and_then(|()| std::fs::write(dir.path().join(PROMPT_FILE), render(req)))
            .map_err(|e| self.transport(e.to_string()))?;
        let spec = SandboxSpec {
            image: self.image.clone(),
            command: self.argv(req),
            workdir: dir.path().to_path_buf(),
            env: self.env(req),
            network: Network::Registries(vec![self.host()]),
            limits: Limits {
                timeout: self.timeout,
                ..Limits::from_config(&self.sandbox_config)
            },
            output_limit: OUTPUT_LIMIT,
            mounts: vec![],
            docker: None,
        };
        let out = self
            .sandbox()
            .await?
            .run(&spec)
            .await
            .map_err(|e| self.transport(format!("sandbox: {e}")))?;
        if out.timed_out {
            return Err(self.transport(format!("no answer within {} s", self.timeout.as_secs())));
        }
        let stderr = self.redactor.redact_str(&out.stderr);
        self.parse(&out.stdout, &stderr)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use attestmr_core::config::{ClaudeCodeOptions, Config, ProviderKind};
    use attestmr_core::Role;

    fn provider(auth: AgentAuth) -> ClaudeCodeProvider {
        let mut pc = Config::from_toml(
            r#"
            [providers.cc]
            kind = "claude_code"
            model = "sonnet"
            roles = ["reviewer_a"]
            "#,
        )
        .unwrap()
        .providers["cc"]
            .clone();
        pc.claude_code = Some(ClaudeCodeOptions { auth, image: None });
        assert_eq!(pc.kind, ProviderKind::ClaudeCode);
        ClaudeCodeProvider::from_config(
            "cc",
            &pc,
            "tok-123".into(),
            &SandboxConfig::default(),
            &Redactor::new(),
        )
    }

    #[test]
    fn the_cli_gets_no_tools_and_no_local_configuration() {
        let mut req = CompletionRequest::new(Role::ReviewerA).user("x");
        req.json_schema = Some(serde_json::json!({
            "$schema": "https://json-schema.org/draft/2020-12/schema",
            "type": "object"
        }));
        let p = provider(AgentAuth::Subscription);
        let argv = p.argv(&req);
        let joined = argv.join(" ");
        let tools = argv.iter().position(|a| a == "--tools").unwrap();
        assert_eq!(argv[tools + 1], "", "no tools at all");
        for flag in [
            "--safe-mode",
            "--strict-mcp-config",
            "--disable-slash-commands",
            "--no-session-persistence",
            "--json-schema",
        ] {
            assert!(joined.contains(flag), "{flag} missing: {joined}");
        }
        assert!(!joined.contains("tok-123"), "the token is never in argv");
        assert!(
            !joined.contains("draft/2020-12"),
            "the meta-schema key is dropped"
        );
        let env = p.env(&req);
        assert_eq!(env["CLAUDE_CODE_OAUTH_TOKEN"], "tok-123");
        assert!(!env.contains_key("ANTHROPIC_API_KEY"));
        assert_eq!(env["CLAUDE_CODE_DISABLE_CLAUDE_MDS"], "1");

        let key = provider(AgentAuth::ApiKey);
        assert!(key.argv(&req).contains(&"--bare".to_owned()));
        assert_eq!(key.env(&req)["ANTHROPIC_API_KEY"], "tok-123");
        assert_eq!(key.host(), "api.anthropic.com");
    }

    #[test]
    fn results_and_failures_are_read_from_the_cli_output() {
        let p = provider(AgentAuth::Subscription);
        let ok = p
            .parse(
                r#"{"type":"result","subtype":"success","is_error":false,"result":"{\"findings\":[]}","structured_output":{"findings":[{"title":"x"}]},"stop_reason":"end_turn","total_cost_usd":0.0052,"usage":{"input_tokens":2,"output_tokens":61,"cache_read_input_tokens":5,"cache_creation_input_tokens":1148},"modelUsage":{"claude-sonnet-5-5":{}}}"#,
                "",
            )
            .unwrap();
        assert_eq!(ok.text, r#"{"findings":[{"title":"x"}]}"#);
        assert_eq!(ok.model, "claude-sonnet-5-5");
        assert_eq!(ok.reported_cost_usd, Some(0.0052));
        assert_eq!(
            (
                ok.usage.input_tokens,
                ok.usage.output_tokens,
                ok.usage.cache_write_tokens
            ),
            (2, 61, 1148)
        );
        let login = p
            .parse(
                r#"{"type":"result","subtype":"success","is_error":true,"api_error_status":401,"result":"Failed to authenticate. API Error: 401 Invalid bearer token"}"#,
                "",
            )
            .unwrap_err();
        assert!(
            matches!(login, LlmError::Http { status: 401, .. }),
            "{login}"
        );
        let long = p
            .parse(
                r#"{"type":"result","subtype":"success","is_error":true,"result":"Prompt is too long"}"#,
                "",
            )
            .unwrap_err();
        assert!(matches!(long, LlmError::ContextExceeded { .. }));
        assert!(p.parse("", "image not found").is_err());
    }

    #[test]
    fn a_retry_conversation_becomes_one_prompt() {
        let mut req = CompletionRequest::new(Role::Judge).user("first");
        req.messages.push(crate::types::Message::assistant("bad"));
        req.messages.push(crate::types::Message::user("fix it"));
        let text = render(&req);
        assert!(text.contains("## Request\n\nfirst"));
        assert!(text.contains("## Your earlier answer\n\nbad"));
        assert!(text.ends_with("fix it\n\n"));
        assert_eq!(
            render(&CompletionRequest::new(Role::Judge).user("only")),
            "only"
        );
    }
}
