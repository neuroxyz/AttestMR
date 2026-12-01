# Worker adapters

AttestMR has no coding agent of its own. It runs an existing agent headless
in the sandbox:
- on its own git worktree and branch;
- with the task in a separate read-only directory, never in the
  repository;
- with network access only to the configured model endpoints and package
  registries.

| Kind | Command it builds |
|---|---|
| `claude_code` | `claude --bare -p ... --output-format stream-json --no-session-persistence --permission-mode dontAsk --allowedTools ... --add-dir /task` |
| `codex` | `codex exec --json --ephemeral --skip-git-repo-check -C /work --sandbox ...` |
| `opencode` | `opencode run ...`, with a generated config file |
| `command` | Any command template, with placeholders for the task file, working directory and model |

```toml
[workers]
default = "claude"
bot_name = "AttestMR"
bot_email = "attestmr@example.com"

[workers.agents.claude]
kind = "claude_code"
image = "your-registry/agent-claude:latest"   # an image with the agent CLI
api_key_env = "ANTHROPIC_API_KEY"
timeout_secs = 1800
```

## After the agent exits

These guardrails reject the change:
- edits outside `[paths] allowed`;
- changes to `.git`;
- large binaries;
- files that look like secrets.

CI configuration edits are flagged. Accepted changes are committed under
the bot identity, with a message built from the requirement ids. The
agent's transcript is stored outside the repository, and reviewers never
see it.

The OpenCode adapter reads output in a format OpenCode does not document;
expect it to need updates.
