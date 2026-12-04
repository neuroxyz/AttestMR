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
image = "ghcr.io/neuroxyz/attestmr-agent-claude:0.1.0"   # docker/agents/claude.Dockerfile
api_key_env = "ANTHROPIC_API_KEY"
timeout_secs = 1800
```

## Claude Code with a subscription

By default the Claude Code worker uses an API key and runs in bare mode,
which loads nothing from the repository. You can use your own Claude
subscription (Pro, Max, Ultra, Team or Enterprise) instead:

1. Run `claude setup-token` on a machine with a browser. Store the printed
   token as a secret named `CLAUDE_CODE_OAUTH_TOKEN`.
2. Configure the agent:

   ```toml
   [workers.agents.claude]
   kind = "claude_code"
   auth = "subscription"   # reads CLAUDE_CODE_OAUTH_TOKEN; set api_key_env to use another name
   image = "ghcr.io/neuroxyz/attestmr-agent-claude:0.1.0"
   endpoints = ["api.anthropic.com"]
   ```

Bare mode ignores subscription tokens, so in this mode AttestMR turns off
the repository's own Claude Code configuration explicitly:
- `--safe-mode`;
- user settings only, with all hooks disabled;
- no MCP servers;
- no skills or commands;
- no subagents;
- no CLAUDE.md or auto memory.

The repository is untrusted, and in headless mode its hooks and MCP servers
would otherwise run without asking.

A live test checks this against the real `claude` CLI, opt-in because it
uses your login:

```sh
ATTESTMR_LIVE=1 cargo test -p attestmr-workers --features live --test live_claude_canary
```

It plants a hook, an MCP server, a CLAUDE.md, a subagent, a skill and a
command in a scratch repository, and checks that none of them loads with
the adapter's flags. It also checks that hooks, the MCP server and the
subagent do load in a control run without those flags. With Claude Code
2.1.333 and 2.1.334 it passes. In those versions, CLAUDE.md is not loaded from an
untrusted folder in either run; the adapter turns it off as well in case
that changes.

A second live test runs the agent the way a run does: the CLI in the
agent image, inside the sandbox, on its own worktree, with the task in a
read-only mount and network only to `api.anthropic.com` through the egress
proxy. It then checks the change with a test the agent never saw, with
network off, and checks that the token is not in the transcript and that a
`CLAUDE.md` planted in the repository was not followed:

```sh
docker build -f docker/agents/claude.Dockerfile -t attestmr-agent-claude:dev .
ATTESTMR_LIVE=1 CLAUDE_CODE_OAUTH_TOKEN=... \
  cargo test -p attestmr-workers --features live --test live_claude_container
```

With Claude Code 2.1.334 on a subscription it passes: the agent implemented
the task in 7 turns, the unseen check passed, and the planted `CLAUDE.md`
was not followed.

`ANTHROPIC_API_KEY` must not be passed to the same agent, because an API key
always takes precedence in headless runs. The configuration is rejected if
it is.

Use this for **your own** runs. Claude Code's
[legal and compliance page](https://code.claude.com/docs/en/legal-and-compliance)
says subscription login is meant for ordinary use of Claude Code. It also
says products built for others should use API keys, and must not route
other people's requests through subscription credentials. A shared or
hosted AttestMR should use API keys. Subscription usage limits assume
ordinary individual use, so long runs may hit them.

## Review roles through Claude Code

The other model roles (reviewers, judge, test author, triage, summary) call
model APIs directly by default. A provider with `kind = "claude_code"` sends
them through the Claude Code CLI instead, so they can use the same
subscription as the coding agent, or an Anthropic API key:

```toml
[providers.claude]
kind = "claude_code"
model = "sonnet"            # or "opus", or a full model id
roles = ["reviewer_a", "judge", "triage", "summary"]
claude_code = { auth = "subscription" }   # reads CLAUDE_CODE_OAUTH_TOKEN

[providers.local]
preset = "ollama"
kind = "openai_compatible"
model = "qwen3-coder:32b"
roles = ["reviewer_b", "test_author"]
```

Each call runs `claude -p` in the agent image
(`ghcr.io/neuroxyz/attestmr-agent-claude`, or `claude_code.image`):
- inside the sandbox, with network only to the model endpoint through the
  egress proxy;
- with no tools at all, so text in a reviewed change cannot make it read,
  write or run anything;
- in an empty working directory that holds only the prompt;
- with the role's own system prompt in place of Claude Code's;
- with hooks, MCP servers, commands, CLAUDE.md and memory turned off, the
  same way as for the coding agent.

Structured answers use the CLI's `--json-schema`, and AttestMR still
validates every answer itself. Token counts come from the CLI's report.

`claude_code` and `anthropic` count as the same provider in the
independence checks, and `sonnet`, `opus` and `haiku` count as the Claude
family. Reviewer A and reviewer B still need different families, so pair a
Claude Code reviewer with a model from another family. The hidden-test
author still needs a different model from the coding agent.

The terms above apply here too: a subscription is for your own runs, and a
shared or hosted AttestMR should use API keys.

A live test runs one structured request through the sandbox:

```sh
ATTESTMR_LIVE=1 CLAUDE_CODE_OAUTH_TOKEN=... \
  cargo test -p attestmr-llm --features live --test live claude_code
```

With Claude Code 2.1.334 on a subscription it passes in a few seconds.

## Other agents and local models

**Codex.** `codex` runs Codex CLI with an OpenAI key.

**Gemini CLI.** `gemini_cli` runs Google's Gemini CLI with a Gemini API key.
Use the agent image from `docker/agents/gemini.Dockerfile`
(`ghcr.io/neuroxyz/attestmr-agent-gemini`):

```toml
[workers.agents.gemini]
kind = "gemini_cli"
image = "ghcr.io/neuroxyz/attestmr-agent-gemini:0.1.0"
model = "gemini-2.5-pro"
api_key_env = "GEMINI_API_KEY"
endpoints = ["generativelanguage.googleapis.com"]
```

The CLI only edits files in a folder it trusts, and trusting the folder also
loads the repository's own `.gemini/` settings. AttestMR turns off their MCP
servers and extensions with command-line flags, and the image's root-owned
system settings turn off hooks and skills, so a change under review cannot
run code through them. Use that image, or copy its
`/etc/gemini-cli/settings.json` into yours. `max_turns` sets the CLI's
`maxSessionTurns`.

**OpenCode.** `opencode` runs any provider that OpenCode supports. Set the
`model` in `provider/model` form, for example a Gemini, DeepSeek or Kimi
model. For local models or custom endpoints, pass OpenCode provider
settings through `opencode_config`:

```toml
[workers.agents.local]
kind = "opencode"
image = "your-registry/opencode:latest"
model = "ollama/qwen3-coder:32b"
endpoints = ["host.docker.internal"]
opencode_config = { provider = { ollama = { npm = "@ai-sdk/openai-compatible", options = { baseURL = "http://host.docker.internal:11434/v1" } } } }
```

AttestMR's permission and update settings for OpenCode always apply. The
agent's network is limited to `endpoints`, so list the model server's host
there.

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
