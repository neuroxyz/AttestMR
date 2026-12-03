# Architecture

AttestMR is a single Rust binary, `attestmr`, plus container images for the
sandbox. It has no hosted service: it runs on a laptop, in CI, or as a
webhook server in your network.

## The big picture

```text
 business documents ──► ingest ──► SPEC.md ──► person approves (frozen, hashed)
                                                   │
             ┌─────────────────────────────────────┤
             ▼                                     ▼
   hidden-test author (model B)           coding agent (model A)
   writes tests from the spec only        Claude Code / Codex / OpenCode / any CLI
   each must fail before the change       in a sandbox, on its own worktree
   sealed with age, outside the repo      never sees the hidden tests
             │                                     │
             └──────────────┬──────────────────────┘
                            ▼
        checks on the branch, all in the sandbox:
        hidden tests · visible tests + coverage · cheating detector
        security scanners + package checks · risk · mutation testing
        migration, refactor, performance and API proofs
                            │
                            ▼
        blind review by two model families (C, D)
        a blocking comment needs a proof that fails on the branch
                            │
                            ▼
        draft merge request + report + signed attestation
        ── a person merges; AttestMR has no merge operation ──
```

In review mode (`attestmr review`) the top half is replaced by an existing
branch: the run starts at the checks, with the merge request's description
as the spec, and ends with comments on that merge request.

Every arrow is an event in an append-only log. A run is a state machine
over that log, so it can stop (for an approval, a budget, a crash) and
resume where it was.

## Crates

| Crate | Responsibility |
|---|---|
| `attestmr-core` | Run model, configuration and its schema, the pipeline state machine, the event log (SQLite or Postgres), redaction, budgets and cost estimates, air-gapped mode. |
| `attestmr-ingest` | Reads Markdown, text, PDF, Word and HTML; extracts requirements, criteria, the interface contract and non-goals; flags text that tries to instruct a model. |
| `attestmr-spec` | The spec, its approval and diff, and hidden acceptance tests: authoring, validation against stubs or the base branch, sealing, and running them against a branch (functions, HTTP, CLI, across services). |
| `attestmr-llm` | Provider trait and clients (Anthropic, OpenAI-compatible, presets for local servers), structured output, prompt hygiene, cost tracking. |
| `attestmr-workers` | Drives existing coding agents headless in the sandbox, one git worktree per run, with guardrails on what they may change. |
| `attestmr-sandbox` | Every container AttestMR starts: limits, egress proxy, services next to the tests, shared localhost, and the filtered Docker API for Testcontainers. |
| `attestmr-quality` | Visible tests, coverage, flaky-test detection, mutation testing, cheating step, risk step, and the migration, refactor, performance and API proofs with their per-language harnesses. |
| `attestmr-analysis` | Tree-sitter parsing, diffs, the cheating detector, risk scoring, migration rules, API diffs and project detection for `init`. |
| `attestmr-security` | Semgrep, gitleaks, OSV-Scanner and linters, package checks (existence, age, typosquatting, licence), triage and the security gate. |
| `attestmr-review` | Blind reviewers, proof verification (three runs, fails on head, passes on base), debate, behaviour summary, canaries. |
| `attestmr-learn` | Verdicts, reviewer precision, conventions learned from dismissals, incident memory. |
| `attestmr-forge` | GitHub, GitLab, Bitbucket and Azure DevOps clients (no merge call exists), the report, team policy rules, attestations. |
| `attestmr-server` | Webhook and JSON API server for forges and the editor extension. |
| `attestmr-cli` | The `attestmr` command: `init`, `doctor`, `ingest`, `check`, `backtest` and the rest. |
| `attestmr-testkit` | Fake models, forges and sandbox for tests. No unit test calls a real model or forge. |

## The sandbox

Everything that runs code from the repository or from a model goes through
one function, `Sandbox::run`, which starts a container with:

- the network off, unless the step needs package registries; then only the
  allow-listed hosts, through an egress proxy container;
- a read-only root filesystem, a size-limited `/tmp` and a small writable
  `/home` (both tmpfs), a non-root user, no capabilities and
  `no-new-privileges`;
- CPU, memory, process and time limits;
- the checkout mounted at `/work`, and nothing else from the host.

Around it, a run can add:

- **services**: databases, caches and brokers from the configuration or the
  Compose file, on a private network with no route out;
- **companions**: the other services of a system, each built in its own
  image, for black-box tests across services;
- **shared localhost**: all of those in one network namespace, as on a
  developer machine;
- **a filtered Docker API** for tests that start their own containers, which
  allows only listed images and confines what they start.

The coding agent gets none of these: no services, no Docker API, and no view
of the data directory where hidden tests are sealed.

## Trust boundaries

| Input | Treated as |
|---|---|
| Business documents, issue and comment text | data; text that tries to instruct a model is flagged to the approver |
| Repository content and the merge request's own changes | data; configuration and service definitions come from the base branch |
| Model output (code, tests, reviews) | untrusted until a test or proof in the sandbox says otherwise |
| Comment commands (`/attestmr approve`) | accepted only from forge-authenticated approvers, at the start of a line |
| Secrets (API keys, forge tokens) | read from the environment, registered with a redactor, never in logs, prompts, reports or events |

## Data

- **Data directory** (outside the repository): the event log database,
  sealed hidden tests, cached proofs, learned verdicts. SQLite by default,
  Postgres for a shared server.
- **Repository**: only what the run produces on its own branch, the spec,
  and, if you choose, the hidden tests published as a permanent suite
  after approval.
- **Forge**: the draft merge request, its report, inline comments, commit
  status and, optionally, a signed in-toto attestation.
