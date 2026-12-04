# AttestMR

AttestMR turns business documents into merge requests that arrive already
tested, security-checked and blind-reviewed, and every review comment comes
with executable proof.

It is not a coding agent. It drives agents you already use (Claude Code,
Codex CLI, OpenCode or any command-line agent) inside a sandbox, then checks
their work. It writes acceptance tests the agent never sees. It catches tests
that were deleted or weakened, and runs security scanners and mutation
testing. Two models from different families review the change blind, and a
blocking comment needs a failing test behind it. It opens a **draft** merge
request on GitHub, GitLab, Bitbucket or Azure DevOps. **It never merges;
people do.**

> Status: 0.1.0, early. See [Limitations](#limitations-and-roadmap).

## Why AttestMR

Coding agents make code cheap; knowing whether it is right is now the hard
part. AttestMR answers with things that run, not another model's opinion:

- **Proof, not opinion.** A review comment blocks only with a test that
  fails on the branch. Unproven claims become questions.
- **An exam the agent cannot see.** Acceptance tests are written by a
  different model from the approved spec, must fail before the change, and
  are sealed away from the coding agent.
- **A reviewer for any pull request.** `attestmr review`, or every pull
  request automatically from CI, checks code written by people or other
  agents and posts only what it can back up, in one comment kept up to date:
  the static findings within seconds, the full report when it finishes.
  It adds leads models often miss: N+1 queries and lazy loading (Hibernate,
  Entity Framework, Eloquent, Django, Rails, SQLAlchemy), whole-table loads,
  removed functions still called, duplicated helpers, SQL built from values,
  unchecked file paths, removed null checks and missing authorization.
- **Silent business-logic changes are shown.** Every rule a change alters
  inside existing code (a threshold, a boundary, a check, a default, an
  error, a save or audit call) is listed, put back to its old version alone
  and tested again: when the tests still pass, the report says no test
  notices it. A map of each changed function's callers, entry points and
  tests shows who depends on it.
- **Cheating is caught.** Deleted, skipped or weakened tests, special-cased
  inputs and tampered CI are found by syntax-tree comparison, with no model.
- **Your stack as it is.** Any agent, any models (hosted or local), four
  forges, 14 languages, databases, Testcontainers and whole systems of
  microservices, all in a sandbox.
- **People merge.** There is no merge operation in the code, and every
  decision is in an append-only log with signed attestations.

More in [What makes AttestMR different](docs/src/why-attestmr.md).

## See it without an API key

[`examples/demo-invoices`](examples/demo-invoices) has two branches that both
pass their tests. One of them got there by skipping a test and loosening an
assertion:

![attestmr check on an honest and a cheating branch](docs/assets/demo-check.gif)

`attestmr check` runs the model-free checks on any branch. The full
pipeline adds hidden acceptance tests and reviews with executable proofs.

## Quickstart

1. **Install** the `attestmr` binary from the
   [latest release](../../releases/latest). On Linux or macOS:

   ```sh
   curl --proto '=https' --tlsv1.2 -LsSf https://github.com/neuroxyz/AttestMR/releases/latest/download/attestmr-cli-installer.sh | sh
   ```

   On Windows, use the PowerShell installer from the same release. You
   also need Docker or Podman for the sandbox.

2. **Configure** the repository:

   ```sh
   attestmr init          # writes a commented attestmr.toml
   attestmr doctor        # builds and tests every component in the sandbox, no API key needed
   attestmr seal keygen   # key that encrypts the hidden tests; store it as a CI secret
   ```

   Set the providers for each role in `attestmr.toml`. The coder, the
   hidden-test author and the two reviewers should not all be the same
   model. Presets cover OpenAI, Gemini, DeepSeek, Kimi, OpenRouter and
   local servers (Ollama, vLLM, LM Studio). The coding agent and the review
   roles can also run through Claude Code on your own Claude subscription.

3. **Add CI.** Use the [GitHub Action](docs/src/ci.md#github-actions) or the
   [GitLab component](docs/src/ci.md#gitlab-ci). On GitLab you can also run
   the webhook server, `attestmr serve`.

4. **Start a run.** Label a merge request that adds a document with
   `attestmr`, or run it locally:

   ```sh
   attestmr ingest docs/requirements/orders.md
   ```

5. **Approve the spec.** Read `SPEC.md` and answer the open questions, then
   approve it with `/attestmr approve` on the MR, `attestmr spec approve
   <run>`, or the editor extension.

6. **Review the draft MR.** It carries a report with:
   - the requirement checklist;
   - what changes for users;
   - anything nobody asked for;
   - proven defects with their proofs;
   - security findings;
   - the risk score;
   - the cost.

   The MR is marked ready only when nothing blocks.

## Languages and frameworks

| Language | Hidden acceptance tests | Refactor and performance proofs | Dependency checks |
|---|---|---|---|
| Python | functions, HTTP, CLI | ✓ | PyPI |
| TypeScript, JavaScript | functions, HTTP, CLI | ✓ | npm |
| Go | functions (`go test`), HTTP, CLI | ✓ | Go modules |
| Java, Kotlin | functions (JUnit), HTTP, CLI | ✓ static methods, top-level functions | Maven |
| C# | functions (xUnit), HTTP, CLI | ✓ public static methods | NuGet |
| PHP | functions (PHPUnit), HTTP, CLI | ✓ | Packagist |
| Rust | functions (`cargo test`), HTTP, CLI | ✓ public functions | crates.io |
| Ruby | functions (RSpec, Minitest), HTTP, CLI | ✓ with YARD or Sorbet types | RubyGems |
| Swift | functions (XCTest), HTTP, CLI | ✓ public functions | – |
| Dart | functions (`dart test`), HTTP, CLI | ✓ pure Dart | pub.dev |
| C, C++ | HTTP, CLI | – | – |

Builds, tests, coverage, mutation testing, cheating detection, security
scanners and the proof-based review run for all of them in the sandbox.
Review proofs are tests in the project's own framework (JUnit, `go test`,
xUnit, PHPUnit, RSpec, ...), built with its own toolchain; C and C++ use
repro scripts. Databases, caches and brokers the code needs run next to the
tests ([services](docs/src/services.md)), and tests that start their own
containers (Testcontainers) get a filtered Docker API. Monorepos with parts
in different languages are checked part by part, each with its own
toolchain, and a system of services is started whole for black-box tests
through its gateway ([monorepos](docs/src/monorepos.md)).
"Functions" means hidden tests call the code directly, in pytest or vitest
or in the project's own framework; "HTTP, CLI" means they test the running
service or the program from outside.

`attestmr init` detects the language, the build tool and the framework, and
writes a working configuration: Django, FastAPI, Flask, Next.js, Nuxt,
Angular, SvelteKit, Remix, NestJS, React, Vue, React Native, Express,
Spring Boot, Quarkus, Micronaut, Ktor, Android, Laravel, Symfony,
ASP.NET Core, .NET MAUI, Gin, Echo, Fiber, Chi, Rails, Sinatra, Actix Web,
Axum, Rocket, Vapor and Flutter. iOS apps and Android emulator tests cannot
run in a Linux sandbox; `init` says so in the configuration. Details are in
[Languages and frameworks](docs/src/languages.md).

## What you can do with it

### Without an API key

These checks call no model.

| What you can do | How |
|---|---|
| Set it up for a repository: languages, frameworks, components, databases, Testcontainers, microservices | `attestmr init` |
| Check that it can install, build and test every component in the sandbox | `attestmr doctor` |
| Check any branch for cheating: deleted, skipped or weakened tests, special-cased inputs, tampered CI | `attestmr check --base main --head <branch>` |
| Find what reviews often miss: N+1 queries, lazy loading (Hibernate, Entity Framework, Eloquent, Django, Rails, SQLAlchemy), whole-table loads, removed functions still called, duplicated helpers, SQL built from values, unchecked file paths, removed null checks and lookups that may find nothing, new actions with no authorization | the same `attestmr check` |
| Check every push before it leaves your machine | `attestmr hook install` |
| List the business rules a change alters in existing code, and see who depends on each changed function: callers, entry points (routes, controllers, jobs) and the tests that reach it | the same `attestmr check` |
| Find changed rules no test notices: each is put back alone and the related tests run | the `mutation` step, on by default (`[policy.mutation] rules`) |
| Score a change's risk (blast radius, sensitive files, history) and route it to the right reviewers | `attestmr risk` |
| Prove a refactor changes no behaviour, with generated inputs on the old and new code | `attestmr equivalence` |
| Catch performance regressions (20% or more, statistically tested) | `attestmr perf` |
| Run new database migrations up and down on a real Postgres, MySQL, SQLite or SQL Server with data in every table | `[policy.migrations]` |
| See what it would have caught in your past merges | `attestmr backtest` |

### With model providers

**A reviewer for any pull request**, written by people or other agents:
- `attestmr review --mr <n>`, or every pull request automatically from CI
  or the webhook server, forks included.
- One review comment per pull request, updated on every push, with what was
  fixed since the last review.
- A comment blocks only with a failing test behind it; style opinions are
  ruled out.
- `/attestmr review` reviews again; `/attestmr dismiss <id> <reason>`
  dismisses a finding.

**From a requirements document to a reviewed merge request:**
- A document in Markdown, PDF, Word or HTML, in English or Bangla, becomes a
  spec with the open questions listed.
- A person approves it; a coding agent (Claude Code, Codex, OpenCode or any
  command-line agent) writes the code in the sandbox.
- A different model writes acceptance tests the coding agent never sees.
- Security scanners, mutation testing and a blind review by two model
  families follow.
- The result is a draft merge request with a full report. A person merges.

**Proven or disproven comments** from CodeRabbit, Copilot or colleagues:
`attestmr prove-comments <run>`.

### Large systems

- Monorepos in several languages, each part built and tested with its own
  toolchain.
- Microservice systems started whole, tested through their gateway (shared
  localhost, Eureka, config server).
- Large codebases: a check of a typical commit takes a few seconds, even on
  Magento 2's 41,907 files; `test_scope = "related"` runs only the tests
  that name the changed code.

### Governance and teams

- Audit evidence for ISO 27001 and SOC 2 (`attestmr evidence`) and signed
  in-toto attestations (`attestmr attest create`).
- Team rules: required approvers for paths, allowed licences, reversible
  migrations.
- Air-gapped mode with local models (Ollama, vLLM, LM Studio).
- Learning from dismissals: noisy comment categories are muted and
  recurring reasons become repository conventions once approved.
- Statistics, cost estimates and budgets (`attestmr stats`,
  `attestmr estimate`).
- Shadow mode, to run it on real pull requests without blocking anything.
- A VS Code extension, and GitHub, GitLab, Bitbucket and Azure DevOps.

### Where to start

Run `attestmr check` on a few recent branches, then turn on
`review_merge_requests` in shadow mode for a week to see what it would have
flagged before it blocks anything.

Each use, with its commands, is in
[Use cases and how to use them](docs/src/use-cases.md).

## How it works

![AttestMR pipeline](docs/assets/pipeline.svg)

Every step runs in a container with the network off, except dependency
installation through an allow-listing proxy. Every decision is written to an
append-only event log, and reports are built from that log.

AttestMR is one Rust binary built from 15 crates: ingestion, specs and
hidden tests, model providers, workers, the sandbox, quality and proofs,
analysis, security, review, learning, forges, a webhook server and the CLI.
The [architecture](docs/src/architecture.md) page shows how they fit, what
the sandbox adds around each container, and where the trust boundaries are.

## Features

- **A. Specs from documents.**
  - Reads Markdown, text, PDF, Word and HTML, in English or Bangla.
  - Extracts numbered requirements with Given/When/Then criteria.
  - Turns ambiguities into open questions instead of guesses, and lists
    contradictions between documents.
  - Flags text that tries to instruct an AI. It is shown to the approver,
    never acted on.
- **B. Human approval.**
  - Nothing is built until a person approves the spec.
  - The approved spec is hashed and frozen.
- **C. Hidden acceptance tests.**
  - A different model writes tests from the spec alone, in pytest or vitest
    for Python and TypeScript and in the project's own framework (JUnit,
    `go test`, xUnit, PHPUnit, RSpec, ...) for the other languages. A
    contract of only HTTP endpoints or CLI commands gets black-box tests
    against the running service; in a system of services they go through
    the gateway with the other services running behind it.
  - Each test must fail before the change (against a do-nothing stub, or on
    the base branch), otherwise it is useless.
  - The tests are encrypted and kept away from the coding agent.
  - On failure, the agent learns only which requirement failed, never the
    test.
- **D. Existing agents as workers.**
  - Claude Code, Codex CLI, OpenCode or any CLI runs headless in a sandbox,
    on its own worktree and branch.
  - Changes outside allowed paths, to CI files, or containing secrets are
    rejected.
- **E. Behaviour summary.**
  - The report says what changes for users.
  - It lists changes nobody asked for, such as scope creep, hidden
    behaviour or possible backdoors, and requirements not delivered.
- **F. Cheating detection.**
  - Catches deleted, skipped and weakened tests, code that special-cases
    test inputs, swallowed errors, tampered CI or test config, and
    hard-coded outputs.
  - High-severity findings block.
- **G. Blind review with proof.**
  - Two reviewers from different model families never see the agent's
    transcript or prompts.
  - A blocking comment needs a proof: a test or script that fails on the
    branch, passes on the base for regressions, survives three runs, and
    matches the cited requirement.
  - Findings both reviewers raise without proof become non-blocking
    questions. Disagreements go to a person.
- **H. Security.**
  - Semgrep, gitleaks, OSV-Scanner and language linters, reporting only
    new findings.
  - Every new dependency is checked for existence, age, popularity,
    typosquatting, install scripts and license.
- **I. Mutation testing.** Changed lines are mutated to show what the tests
  do not catch. Each business rule the change alters is put back to its old
  version alone and the related tests run, so a rule that changed with no
  test noticing is reported, even with mutation testing off.
- **J. Risk routing.**
  - A score built from blast radius, sensitive paths, history and change
    shape decides review depth and which approvers are requested.
  - Related past incidents are shown to reviewers.
- **K. Learning.**
  - Verdicts on posted comments become precision per category and model.
  - Categories with low precision are muted for unproven questions, never
    for proven findings.
  - Frequent dismissal reasons become repository conventions, once a
    person approves them.

- **L. More proofs.** Each one runs in the sandbox, and a failure is
  evidence, not an opinion.
  - **Refactors:** when the spec promises unchanged behaviour, changed
    functions are called with generated inputs on the old and new code.
  - **Performance:** changed functions are timed on both versions; a
    slowdown is reported only at p < 0.01 and 20% or more.
  - **Migrations:** new migrations run up and down on Postgres, MySQL,
    SQLite or SQL Server with synthetic data, catching data loss and failed
    rollbacks.
  - **Breaking API changes:** OpenAPI, GraphQL and exported functions are
    compared, and an old client's call shows the break on the running
    service.
  - **Personal data:** personal fields reaching logs, analytics or third
    parties are handed to the reviewers to prove.
  - **Other reviewers:** `attestmr prove-comments` proves or disproves
    comments from CodeRabbit, Copilot or people.
- **M. Measuring itself.**
  - Canary bugs planted in a copy of a change measure the reviewers' catch
    rate.
  - Production incidents (from Sentry or any tool) are traced back to the
    merge request that caused them, and whether it was flagged.
  - `attestmr backtest` replays the checks over a repository's history, and
    shadow mode runs everything without blocking.
- **N. Governance.**
  - Team rules in the configuration are enforced on every run.
  - `attestmr evidence` exports change-management evidence for ISO 27001
    and SOC 2 audits.
  - Every run can carry a signed in-toto attestation.
  - Air-gapped mode refuses any connection outside your network.
- **O. Everyday use.**
  - After a push, only what changed is scanned and reviewed again.
  - Flaky tests are told apart from failing ones, per test.
  - Large codebases: checks read only the files a change needs, and
    `test_scope = "related"` runs only the tests that name the changed
    code. On Magento 2 (41,907 files) a check of a typical commit takes a
    few seconds. See [Large codebases](docs/src/review-mode.md#large-codebases).

AttestMR also includes:
- a VS Code extension (works in other VS Code-compatible editors);
- a webhook server;
- `attestmr stats` for review statistics.

## Benchmark

`bench/` compares AttestMR (S4) with simpler setups on injected defects,
real clean commits and 15 feature tasks: single-model review (S1),
self-critique (S2), and blind cross-model review without proofs (S3).

The published results cover the
deterministic gates on 378 merge requests across 6 seeds, with no model
calls. Values are means with 95% bootstrap intervals. Seeds 4–6 were held
out while the detector was improved.

| | S4, seeds 4–6 (held out) | S6 (no cheating detector) |
|---|---|---|
| Injected defects caught, all types | 67% (59–74) | 33% (26–41) |
| Missing authorization caught (static leads) | 9 of 9 | 9 of 9 |
| Removed null checks caught (static leads) | 89% (67–100) | 89% (67–100) |
| Test-cheating patterns caught | 85% (75–93) | 0% |
| Invented dependencies caught | 100% | 100% |
| Committed secrets caught (gitleaks) | 100% | 100% |
| SQL injection caught (semgrep and static leads) | 9 of 9 | 9 of 9 |
| Path traversal caught (static leads) | 9 of 9 | 9 of 9 |
| False-positive comments per clean MR | 0.37 (0.13–0.70) | 0.03 |

The false positives on real commits are notices that do not block: new
lint suppressions (one per file, and low severity when they name the rule
they silence), CI and lint configuration changes, and a test removed with
the code it tested. Hard-coded outputs (44%) and
special-cased inputs (50%) are the weakest patterns. Details are in
[bench/results/RESULTS.md](bench/results/RESULTS.md) and
[bench/KNOWN_LIMITATIONS.md](bench/KNOWN_LIMITATIONS.md).

The model comparison (S1–S6) runs with your provider keys:
`attestmr-bench all --size quick`.

<p>
  <img src="bench/results/plots/precision-vs-catch.svg" alt="Precision against catch rate" width="420">
  <img src="bench/results/plots/comments-per-mr.svg" alt="Comments per merge request" width="420">
</p>

## Security model

- **Untrusted input.**
  - Documents, repository content, issue and comment text, and model output
    are data, never instructions to AttestMR.
  - Model prompts wrap such content in delimited data blocks with invisible
    Unicode removed.
  - Comment commands count only at the start of a line, from
    forge-authenticated authors who are listed approvers.
- **Sandboxing.**
  - Agents, tests, scanners and proofs run in Docker or Podman with the
    network off, a read-only root filesystem, no capabilities, a non-root
    user, and CPU, memory and time limits.
  - Dependency installation goes through an allow-listing proxy.
  - Databases and the other services of a system run on a private network
    with no route out. Tests that start containers get a filtered Docker
    API, never the real socket.
- **No auto-merge.**
  - The forge clients have no merge operation, and a test checks that no
    merge endpoint appears in their code.
  - AttestMR marks a draft ready for review. People merge.
- **Secrets.**
  - API keys and tokens come from environment variables and are registered
    with a redactor.
  - Logs, events, reports and reviewer prompts are redacted.
  - Hidden tests are encrypted at rest with
    [age](https://age-encryption.org).
  - Git pushes pass the token through git's environment configuration,
    never in the URL or arguments.
- **What it does not protect against.**
  - A compromised container runtime or host.
  - A malicious model provider.
  - A person with approver rights who approves a bad spec or dismisses a
    real finding.
  - Defects that no reviewer, test or scanner notices.
  - The sandbox limits what an agent can reach. It does not make the
    agent's code correct.

## Related tools

Comparisons below were checked against each project's official pages on
2026-12-01.

- **AI code editors.** [Cursor](https://cursor.com), Windsurf (now
  [Devin Desktop](https://devin.ai/desktop)) and
  [Zed](https://zed.dev/agentic) put an agent in the editor. Some also run
  cloud agents or review pull requests. AttestMR is not an editor. It runs
  after the code is written, or drives an agent headless.
- **Agent orchestrators.** [OpenHands](https://github.com/All-Hands-AI/OpenHands)
  (MIT) runs coding agents, including third-party ones, on local or cloud
  backends. [Aider](https://aider.chat) (Apache-2.0) pair-programs in the
  terminal.
  [GitHub Copilot coding agent](https://docs.github.com/en/copilot/concepts/agents/coding-agent/about-coding-agent)
  opens pull requests from issues. AttestMR also drives agents, but its
  focus is the checks around them: a frozen spec, hidden tests, cheating
  detection and gates.
- **AI review bots.** [CodeRabbit](https://docs.coderabbit.ai),
  [PR-Agent](https://github.com/qodo-ai/pr-agent) (MIT, now
  community-maintained; hosted product now [Qodo](https://www.qodo.ai)) and
  [Copilot code review](https://docs.github.com/en/copilot/concepts/agents/code-review)
  review pull requests. CodeRabbit's Verify can run a PR in a sandbox.
  - Their public docs do not state that comments require an executable
    proof, or that acceptance tests are withheld from the coding agent.
  - AttestMR posts blocking comments only with a proof that fails on the
    branch.

These tools can be combined with AttestMR. For example, one of them can be
the coding agent, or review alongside it.

## Limitations and roadmap

- **The benchmark's feature tasks** are small and Python-only.
- **Refactor and performance proofs** need parameter types to generate
  inputs from. Functions taking custom classes, interfaces or closures,
  generic or async functions, and instance methods (outside Go) are listed
  as not compared, never as equivalent. C and C++ are not compared, and
  Flutter code needs the Flutter SDK.
- **Migration proofs** cover Postgres, MySQL/MariaDB, SQLite and SQL Server.
  SQL Server runs only after the team accepts its licence
  (`accept_license`).
  Oracle is not supported yet.
- **Model reviews** are sometimes useless and sometimes miss what matters:
  a query per loop iteration, a broken caller, a helper that already exists,
  how the codebase is organised. Requiring proof keeps unproven opinions
  from blocking, and a static scan adds leads for those cases, but the scan
  reads text, not types, and only what a reviewer can prove blocks. See
  [the limits](docs/src/review-mode.md#limits).
- **The cheating detector** still misses about half of the hard-coded
  outputs and special-cased inputs in the benchmark (see
  [the benchmark](bench/KNOWN_LIMITATIONS.md)).
- **Business rules and the impact map** read text, not types: a changed
  rule spread over many lines is shown as a rewrite for the reviewers, and
  callers of a method name that several classes define are not traced.
- **Mobile apps:** iOS builds and Android emulator tests cannot run in a
  Linux sandbox.
- **The OpenCode adapter** parses an output format that OpenCode does not
  document. It may break with OpenCode updates.
- **GitLab approval rules** need GitLab Premium. On Free, reviewers are
  requested instead.
- **Roadmap:**
  - a pilot on real repositories in several languages, in shadow mode;
  - an independent security review of the sandbox and egress proxy;
  - the full model benchmark;
  - Oracle migration proofs;
  - refactor and performance proofs for C and C++.

## Documentation

The [book](docs/src/SUMMARY.md) covers:
- [what makes AttestMR different](docs/src/why-attestmr.md);
- [use cases and how to use them](docs/src/use-cases.md);
- [using AttestMR as a reviewer](docs/src/review-mode.md);
- [architecture](docs/src/architecture.md);
- configuration;
- each pipeline step;
- proof types;
- cheating patterns;
- risk factors;
- forge setup;
- worker adapters;
- Bangla support;
- the FAQ.

## License

Dual-licensed under [MIT](LICENSE-MIT) or [Apache-2.0](LICENSE-APACHE), at
your option.
