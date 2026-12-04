# Configuration reference

<!-- Generated from docs/config.schema.json by the attestmr-core tests; do not edit by hand. -->

AttestMR reads `attestmr.toml` from the repository root. Every section is optional and unknown keys are rejected. `attestmr init` writes a commented starting point. The machine-readable schema is [`config.schema.json`](../config.schema.json).

## `[forge]`

| Key | Type | Default | Description |
|---|---|---|---|
| `base_url` | string |  | API base URL for self-hosted instances; defaults to the public service. |
| `bot_username` | string |  | AttestMR's own forge account; its comments are never treated as commands. |
| `kind` | one of `"github"`, `"gitlab"`, `"bitbucket"`, `"azure_devops"` |  |  |
| `project` | string |  | `owner/repo` on GitHub, `group/project` on GitLab, `workspace/repo` on Bitbucket, `organization/project/repository` on Azure DevOps. |
| `run_url` | string |  | Link to a run's event log in reports, with `{run}` for the run id (e.g. `https://attestmr.example.com/runs/{run}`). |
| `token_env` | string |  | Environment variable with a token: a GitHub PAT, a GitLab project or group token, a Bitbucket access token, or an Azure DevOps personal access token. |
| `webhook_secret_env` | string |  | Environment variable with the webhook secret (GitHub HMAC key or GitLab secret token). |

## `[forge.github_app]`

| Key | Type | Default | Description |
|---|---|---|---|
| `client_id` | string |  | The app's client ID (recommended by GitHub) or numeric app ID. |
| `installation_id` | integer |  | Looked up from the repository when not set. |
| `private_key_env` | string |  | Environment variable holding the app's PEM private key. |

## `[ingest]`

| Key | Type | Default | Description |
|---|---|---|---|
| `max_document_mb` | integer | `20` | Larger documents are refused. |
| `pdf_image` | string |  | Image with `pdftotext` (poppler-utils). PDFs are converted inside the sandbox when set; otherwise a built-in Rust extractor is used. |

## `[memory]`

Incident memory: past incidents and bug fixes shown to reviewers.

| Key | Type | Default | Description |
|---|---|---|---|
| `max_fix_commits` | integer | `2000` | How many bug-fix commits to index, newest first. |
| `max_notes` | integer | `8` | Matches shown to reviewers per change. |
| `postmortem_dirs` | list of string | see `attestmr init` | Folders (relative to the repository) with postmortems or incident write-ups. |

## `[memory.embeddings]`

| Key | Type | Default | Description |
|---|---|---|---|
| `batch` | integer | `64` | Texts per request. |
| `model` | string |  | Embedding model, e.g. `text-embedding-3-small` or `nomic-embed-text`. |
| `provider` | string |  | A `[providers.<name>]` entry of kind `openai_compatible`; its base URL and key are used. It needs no roles. |

## `[paths]`

| Key | Type | Default | Description |
|---|---|---|---|
| `allowed` | list of string | `["**"]` | Globs the coder may change. Anything else is rejected after the worker exits. |
| `sensitive` | list of string | `[]` | Globs that raise the risk score (auth, payments, migrations, ...). |

## `[policy]`

| Key | Type | Default | Description |
|---|---|---|---|
| `required_approvers` | list of string | `[]` | Users or groups always requested as MR approvers. |
| `routing` | list of table | see `attestmr init` | Risk-based routing: the rule with the highest `min_score` at or below the change's risk score decides review depth and approvers. |
| `rules` | list of table | `[]` | The team's own rules, enforced on every run and exported as evidence. |
| `shadow` | boolean | `false` | Run everything but block nothing: no inline comments, a passing commit status that says what would have blocked, and the merge request left as a draft. For trying AttestMR out before trusting it. |
| `spec_approvers` | list of string | `[]` | Users or groups allowed to approve specs. |

## `[policy.api]`

Calls to the running service that show a breaking API change.

| Key | Type | Default | Description |
|---|---|---|---|
| `headers` | table of string |  | Headers every old-client call sends, for endpoints behind authentication. Values name environment variables holding test credentials (`env:NAME`), so no secret lives in this file; the values reach only the sandbox and are redacted from all output. |

## `[policy.budgets]`

| Key | Type | Default | Description |
|---|---|---|---|
| `max_usd_per_run` | number |  | Hard limit for all model calls in one run. `None` means unlimited. |

## `[policy.budgets.max_usd_per_step]`

Optional tighter limits for single steps.

| Key | Type | Default | Description |
|---|---|---|---|
| `cheat_check` | number |  | Amount in US dollars |
| `code` | number |  | Amount in US dollars |
| `hidden_tests` | number |  | Amount in US dollars |
| `ingest` | number |  | Amount in US dollars |
| `learn` | number |  | Amount in US dollars |
| `mutation` | number |  | Amount in US dollars |
| `open_mr` | number |  | Amount in US dollars |
| `review` | number |  | Amount in US dollars |
| `risk` | number |  | Amount in US dollars |
| `security` | number |  | Amount in US dollars |
| `spec_approval` | number |  | Amount in US dollars |
| `test` | number |  | Amount in US dollars |

## `[policy.cheating]`

| Key | Type | Default | Description |
|---|---|---|---|
| `block_at` | one of `"low"`, `"medium"`, `"high"` | `"high"` | Findings at or above this severity keep the MR from being marked ready. |
| `enabled` | boolean | `true` | Run the test-integrity (cheating) detector. Off only for ablation studies. |
| `severity` | table of one of `"low"`, `"medium"`, `"high"` |  | Severity per finding kind, e.g. `{ ERROR_SWALLOWED = "high" }`. |

## `[policy.hidden_tests]`

| Key | Type | Default | Description |
|---|---|---|---|
| `allow_same_model` | boolean | `false` | Allow the test author to be the same model as the coder. Weakens the exam: a model tends to share blind spots with itself. |
| `enabled` | boolean | `true` | Write and run hidden acceptance tests. Turning this off removes the strongest check on whether requirements are met; it exists for ablation studies and repositories without a supported test framework. |
| `judge_tests` | boolean | `true` | Before sealing, have the `judge` model check that each test checks what its criterion says. Unfaithful tests are rewritten once, then dropped. Needs a provider with the judge role; skipped without one. |
| `max_retries` | integer | `2` | Coder attempts after the first when hidden tests fail. |
| `publish_after_approval` | boolean | `false` | After a human approves the MR, propose a follow-up commit adding the hidden tests to the repository as a permanent acceptance suite. |
| `seal_key_env` | string | `"ATTESTMR_SEAL_KEY"` | Environment variable holding the age identity that seals hidden tests. |

## `[policy.learn]`

What AttestMR may change on its own from reviewer verdicts. Every change is logged as an event and shown in the report.

| Key | Type | Default | Description |
|---|---|---|---|
| `convention_min_dismissals` | integer | `3` | Similar dismissal reasons needed to propose a repository convention. |
| `enabled` | boolean | `true` | Apply learned policies at all. |
| `min_verdicts` | integer | `10` | Accepted plus dismissed verdicts a cell needs before it counts. |
| `mute_upper_bound` | number | `0.5` | Unproven (AGREED) findings of a category are muted when the upper bound of its 95% precision interval is below this. PROVEN findings are never muted automatically. |
| `prefer_precise_reviewer` | boolean | `true` | With a single-reviewer route for medium risk, use the reviewer whose model has the higher precision on this repository. |

## `[policy.migrations]`

Database migrations: static rules always; with `database` set, new SQL migrations are also run up and down on a real database in the sandbox.

| Key | Type | Default | Description |
|---|---|---|---|
| `accept_license` | boolean | `false` | Accept the licence of a database whose image requires it (the SQL Server Developer Edition terms). Without it, SQL Server migrations get the static rules only. |
| `database` | string |  | `postgres`, `mysql` (also for MariaDB), `sqlserver` or `sqlite` to prove migrations on that database. Unset: static rules only, since SQL written for one database fails on another for the wrong reason. |
| `image` | string |  | Image of the database server (for SQLite, any image with Python). Default: postgres:16-alpine, mysql:8.4, python:3.12-slim or mcr.microsoft.com/mssql/server:2022-latest. |

## `[policy.mutation]`

| Key | Type | Default | Description |
|---|---|---|---|
| `enabled` | boolean | `false` | Run mutation testing on every run. Risk routing can also require it. |
| `max_changed_lines` | integer | `300` | Above this many changed lines, a deterministic sample is mutated and the report says so. |
| `parallel` | integer | `1` | Mutants and rules tested at once, each in its own copy of the checkout with its own services. Raise it only when the tests use one core and the machine has spare ones: a suite that already uses every core (pytest-xdist, Maven forks) runs slower side by side. |
| `rules` | boolean | `true` | Put back each business rule the change alters (a threshold, a boundary, a check, an effect) one at a time and run the related tests, to show which changed rules no test notices. Runs even when mutation testing is off; needs `test_commands`. |
| `scope` | one of `"related"`, `"all"` | `"related"` | Which tests run against each mutant: the ones related to the changed code (test classes or files that name it, the changed Go packages, Jest's and Vitest's related tests), or the whole suite. A large suite run once per mutant takes hours; related tests are the ones that should catch it. |
| `timeout_secs` | integer | `1800` | Time box for each mutation run (visible and hidden tests run separately). |

## `[policy.performance]`

Timing changed functions on the old and new code.

| Key | Type | Default | Description |
|---|---|---|---|
| `block` | boolean | `false` | A measured slowdown blocks the merge request instead of only being reported. |
| `enabled` | boolean | `false` |  |
| `paths` | list of string | `[]` | Hot paths: only changed files matching these globs are timed (all when empty). |

## `[policy.quality]`

| Key | Type | Default | Description |
|---|---|---|---|
| `add_tests_attempts` | integer | `1` | How many times the coder is asked to add missing tests. |
| `min_changed_line_coverage` | number | `0.8` | Below this share of covered changed lines, the coder is asked to add tests. |
| `test_scope` | one of `"related"`, `"all"` | `"all"` | `all` runs the whole test suite of each touched component; `related` runs only the tests that name the changed code (Maven, Gradle, `go test`, pytest, Jest, Vitest), for suites too slow to run on every push. Unrecognised runners run everything. |

## `[policy.review]`

| Key | Type | Default | Description |
|---|---|---|---|
| `add_regression_tests` | boolean | `false` | Add verified proof tests to the MR as regression tests, in a separate commit. |
| `canary_rate` | number | `0.0` | Share of runs (0 to 1) that also get a canary: a known bug planted in a copy of the change, to measure whether the reviewers catch it. Each canary costs one more review. Results show in `attestmr stats`. |
| `context_budget_chars` | integer | `24000` | Characters of related code (definitions and callers) given to reviewers. |
| `ignore` | list of string | `[]` | Files the reviewers skip, as globs, on top of lock files, vendored and build folders, minified bundles and files marked as generated. They are still built, tested and scanned. |
| `incremental` | boolean | `true` | After a push, review again only the files whose change differs from the last review of the same branch; findings elsewhere carry over. |
| `max_diff_chars` | integer | `120000` | A diff larger than this (in characters) is reviewed in parts, one per component or top-level folder, and the findings are merged. |
| `max_fix_loops` | integer | `2` | Rounds of "fix the proven findings, then review again". |
| `proof_runs` | integer | `3` | Each proof runs this many times; inconsistent results mean flaky, rejected. |
| `review_drafts` | boolean | `false` | Review draft merge requests too. |
| `review_merge_requests` | boolean | `false` | Review every merge request AttestMR did not open, on opening and on every push, when `attestmr ci-event` runs in its CI (review mode). |

## `[pricing]`

Prices per model id, used for cost tracking and budgets.

## `[pricing.<name>]`

USD per million tokens.

| Key | Type | Default | Description |
|---|---|---|---|
| `cache_read_per_mtok` | number |  |  |
| `cache_write_per_mtok` | number |  |  |
| `input_per_mtok` | number |  |  |
| `output_per_mtok` | number |  |  |

## `[privacy]`

For organisations that cannot send code outside their network.

| Key | Type | Default | Description |
|---|---|---|---|
| `air_gapped` | boolean | `false` | Refuse any configuration, and any connection at run time, that would reach a host outside the private network: model servers, the forge, package mirrors and agent endpoints must all be internal. |
| `allowed_hosts` | list of string | `[]` | Internal hosts with public-looking names (`llm.acme.com.bd`, or `*.mirror.acme.com`). Loopback, private addresses, single-label names and .internal/.local/.corp/.lan names are private already. |

## `[project]`

| Key | Type | Default | Description |
|---|---|---|---|
| `build_commands` | list of string | `[]` |  |
| `cli_command` | string |  | How to invoke the project's CLI, for contracts with CLI commands (e.g. "python -m orders.cli"). |
| `components` | list of table | `[]` | Parts of a monorepo, each with its own folder, toolchain and commands. A run checks the components its change touches; the top-level commands apply when there are none. |
| `compose_file` | string |  | Also take services from this Compose file (entries with an `image`; the ones built from the repository are the application itself). |
| `container_images` | list of string | `[]` | Images that tests may start themselves (Testcontainers), e.g. `["postgres:16", "confluentinc/cp-kafka"]`. When set, test commands get a filtered Docker API; empty means tests cannot start containers. |
| `coverage_command` | string |  | Runs the tests with coverage. Defaults per language: coverage.py, c8, cargo-llvm-cov. |
| `coverage_format` | one of `"coverage_py"`, `"istanbul"`, `"llvm_cov"` |  |  |
| `coverage_report` | string |  | Report written by `coverage_command`, relative to the repository root. |
| `entry_component` | string |  | The component black-box hidden tests call (e.g. the API gateway). Every other component with a `serve_command` runs next to it, reachable by its component name. Default: the first component that serves. |
| `env` | table of string |  | Environment for test, serve and proof commands, e.g. pointing the application at a service: `SPRING_DATASOURCE_URL = "jdbc:postgresql://db:5432/app"`. |
| `install_commands` | list of string | `[]` | Dependency installation, run with network access to `[sandbox] registries` only. |
| `languages` | list of one of `"python"`, `"typescript"`, `"javascript"`, `"rust"`, `"go"`, `"java"`, `"kotlin"`, `"php"`, `"csharp"`, `"swift"`, `"dart"`, `"ruby"`, `"cpp"` | `[]` |  |
| `lint_commands` | list of string | `[]` |  |
| `serve_command` | string |  | Starts the service for contracts with HTTP endpoints; must listen on `serve_port`. |
| `serve_port` | integer | `8000` |  |
| `services` | list of table | `[]` | Databases, caches and brokers the tests, the service and proofs need. Each runs from its own image on a private network, reachable by `name`. Read from the base branch, so a merge request cannot change what runs during its own check. |
| `shared_localhost` | boolean | `false` | Run the tests, the services and the other components in one network namespace, as on a developer machine: `localhost:5432` reaches the database and `localhost:8761` the discovery server. Use it when the project's configuration points at `localhost`; every service must listen on its own port. |
| `team_language` | one of `"en"`, `"bn"` | `"en"` | Language used for human-facing text such as specs and summaries. |
| `test_commands` | list of string | `[]` | Shell commands run inside the sandbox, from the repository root. |

## `[providers]`

Named LLM providers. The key is a free-form name used in reports.

## `[providers.<name>]`

| Key | Type | Default | Description |
|---|---|---|---|
| `api_key_env` | string |  | Name of the environment variable holding the API key. Keys never live in this file. |
| `base_url` | string |  | Overrides the provider's default endpoint, e.g. for a proxy or a local server. |
| `kind` | one of `"anthropic"`, `"openai_compatible"`, `"claude_code"` |  |  |
| `max_output_tokens` | integer | `8192` |  |
| `max_retries` | integer | `2` | Retries for transient HTTP failures (rate limits, overload), not for bad output. |
| `model` | string |  |  |
| `native_structured_output` | boolean | `false` | Ask the provider to enforce the JSON schema itself. Output is validated locally either way. |
| `preset` | one of `"openai"`, `"gemini"`, `"deepseek"`, `"kimi"`, `"openrouter"`, `"ollama"`, `"vllm"`, `"lmstudio"` |  | Defaults for a known OpenAI-compatible service: base URL, API key variable, token-limit field and JSON output mode. Settings written here override the preset. |
| `roles` | list of one of `"coder"`, `"test_author"`, `"reviewer_a"`, `"reviewer_b"`, `"triage"`, `"summary"`, `"judge"` | `[]` |  |
| `timeout_secs` | integer | `600` |  |

## `[providers.<name>.anthropic]`

| Key | Type | Default | Description |
|---|---|---|---|
| `api_version` | string |  | Value of the `anthropic-version` header. |
| `workspace_id` | string |  | Required for organization-scoped keys. |

## `[providers.<name>.claude_code]`

How a `kind = "claude_code"` provider runs.

| Key | Type | Default | Description |
|---|---|---|---|
| `auth` | one of `"api_key"`, `"subscription"` | `"api_key"` | `api_key` (default, reads ANTHROPIC_API_KEY) or `subscription` (reads CLAUDE_CODE_OAUTH_TOKEN from `claude setup-token`; for your own use only). |
| `image` | string |  | Image with the CLI; defaults to the published `attestmr-agent-claude` image. |

## `[providers.<name>.openai]`

| Key | Type | Default | Description |
|---|---|---|---|
| `max_tokens_field` | one of `"max_completion_tokens"`, `"max_tokens"` |  | Which request field carries the output limit. OpenAI deprecated `max_tokens`, but many local servers still only understand it. Defaults to the preset's choice, else `max_completion_tokens`. |
| `response_format` | one of `"json_schema"`, `"json_object"`, `"prompt"` |  | Defaults to the preset's choice, else the prompt alone. |
| `seed` | integer |  |  |
| `system_role` | one of `"system"`, `"developer"` | `"system"` | Role used for the system prompt. Newer OpenAI models prefer `developer`. |
| `temperature` | number |  |  |

## `[sandbox]`

| Key | Type | Default | Description |
|---|---|---|---|
| `cpus` | number | `2.0` |  |
| `dependency_cache` | boolean | `false` | Keep package caches (pip, uv, npm, Maven, Gradle, Composer, Go) between runs under the data directory, keyed by the image, the install command and every manifest and lock file. Entries are written once and never changed. Code that runs during installation can write into the entry its run creates, so turn this on where merge requests come from people the team trusts. |
| `egress_proxy_image` | string | `"ghcr.io/neuroxyz/attestmr:0.1.0"` | Image that runs the egress proxy for allow-listed network steps; the attestmr image of this release by default. Empty turns those steps off. |
| `images` | table of string | see below | Base image per language. |
| `memory_mb` | integer | `4096` |  |
| `output_limit_bytes` | integer | `262144` | Bytes kept from each of stdout and stderr. |
| `pids_limit` | integer | `512` |  |
| `registries` | list of string | see `attestmr init` | Hosts reachable from dependency-installation steps. Everything else stays blocked. |
| `runtime` | one of `"docker"`, `"podman"`, `"auto"` | `"auto"` |  |
| `timeout_secs` | integer | `900` |  |
| `tmpfs_mb` | integer | `1024` |  |

## `[security]`

Scanners, package checks and the security gate.

| Key | Type | Default | Description |
|---|---|---|---|
| `block_severities` | list of string | `["critical","high"]` | Severities that block the MR; others only warn. |
| `dismiss` | list of table | `[]` | Findings dropped by rule, with the reason shown in the report. |
| `eslint_node_path` | string | `"/usr/local/lib/node_modules"` | Module search path for eslint-plugin-security in the eslint image. |
| `hosts` | table of list of string | see below | Hosts each scanner may reach. Scanners not listed run with the network off. |
| `images` | table of string | see below | Image per scanner. A scanner without an image is not run. |
| `license_allow` | list of string | see `attestmr init` | Licenses new dependencies may use (SPDX ids). |
| `min_package_age_days` | integer | `30` | Packages younger than this are flagged. |
| `registry_urls` | table of string |  | Base URLs of the package registries; overridable for mirrors and tests. |
| `semgrep_configs` | list of string | `["p/default"]` | Semgrep rulesets (registry names or paths inside the repository). |

## `[storage]`

| Key | Type | Default | Description |
|---|---|---|---|
| `data_dir` | string |  | Where events, hidden tests and transcripts live. Must be outside the repository. |
| `database_url` | string |  | `sqlite://...` or `postgres://...`. Defaults to SQLite in the data directory. Can also be set with ATTESTMR_DATABASE_URL, which keeps credentials out of the file. |

## `[workers]`

Coding agents AttestMR drives. AttestMR has no coding agent of its own.

| Key | Type | Default | Description |
|---|---|---|---|
| `agents` | table of table |  |  |
| `bot_email` | string | `"attestmr@localhost"` |  |
| `bot_name` | string | `"AttestMR"` | Identity for commits made on the work branch. |
| `default` | string |  | Name of the agent in `agents` used for coding. |
| `keep_worktrees` | boolean | `false` | Keep worktrees after the run for inspection. |
| `max_binary_kb` | integer | `256` | Binary files larger than this are rejected. |

## `[workers.agents.<name>]`

| Key | Type | Default | Description |
|---|---|---|---|
| `api_key_env` | string |  | Environment variable with the agent's API key; passed into the sandbox for this step only. |
| `auth` | one of `"api_key"`, `"subscription"` | `"api_key"` | Claude Code only: `api_key` (default) or `subscription`. Subscription mode reads a token from `claude setup-token` (in `api_key_env`, default `CLAUDE_CODE_OAUTH_TOKEN`) and runs with the repository's own Claude Code settings, hooks, MCP servers and CLAUDE.md turned off. |
| `codex_sandbox` | string |  | Codex only: value for `--sandbox`. |
| `command` | list of string | `[]` | For `command`: argv template. Placeholders: {task_file}, {workdir}, {model}. |
| `endpoints` | list of string | `[]` | Hosts the agent may reach (its model API). Package registries are added from [sandbox]. |
| `image` | string |  | Container image with the agent CLI installed. |
| `kind` | one of `"claude_code"`, `"codex"`, `"opencode"`, `"gemini_cli"`, `"command"` |  |  |
| `max_budget_usd` | number |  | Spend cap passed to agents that support one. |
| `max_turns` | integer |  |  |
| `model` | string |  | Model id passed to the agent; also used to keep the hidden-test author independent. |
| `opencode_config` | value |  | OpenCode only: merged into its config file, e.g. a `provider` block for a local or custom endpoint. Permission and update settings stay AttestMR's. |
| `timeout_secs` | integer | `3600` |  |
