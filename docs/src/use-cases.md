# Use cases and how to use them

## At a glance

### Without an API key

These checks call no model.

| What you can do | How |
|---|---|
| Set it up for a repository: languages, frameworks, components, databases, Testcontainers, microservices | `attestmr init` |
| Check that it can install, build and test every component in the sandbox | `attestmr doctor` |
| Check any branch for cheating: deleted, skipped or weakened tests, special-cased inputs, tampered CI | `attestmr check --base main --head <branch>` |
| Find what reviews often miss: N+1 queries, lazy loading (Hibernate, Entity Framework, Eloquent, Django, Rails), whole-table loads, removed functions still called, duplicated helpers | the same `attestmr check` |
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

The sections below take each use in turn: who it is for, what you get, and
the commands.

## Setup

Every use starts the same way:

```sh
attestmr init      # detects languages, frameworks, components and services
attestmr doctor    # installs, builds and tests every component in the sandbox; no API key
```

Run `doctor` until it says `ready`. It names the command or test that fails
and usually why (a missing environment variable, a service the tests
expect, a port two services share).

## 1. From a requirements document to a reviewed merge request

**For** teams whose work starts as a business document: a product brief, a
tender, a ticket written by a non-developer, in English or Bangla.

**You get** a draft merge request with the code, a requirement checklist,
the result of acceptance tests the agent never saw, security and cheating
findings, a risk score, and review comments that each come with a failing
test.

```sh
attestmr seal keygen                       # once; store the key as a CI secret
attestmr ingest docs/requirements/orders.md
attestmr spec show <run>                   # read SPEC.md, answer open questions
attestmr spec answer <run> REQ-002 -- "EUR only"
attestmr spec approve <run>
attestmr run resume <run>                  # tests, coding, checks, review
attestmr report <run>
```

In CI, label a merge request that adds a document with `attestmr`, and
approve the spec with an `/attestmr approve` comment. When the document
changes, `attestmr spec update <run> new.md` starts a follow-up run that
keeps the tests of unchanged requirements.

## 2. Reviewing pull requests written by people or other agents

**For** teams that write code themselves, or let Copilot, Cursor, Claude
Code or Codex open pull requests, and want a reviewer whose comments come
with proof.

**You get** the full set of checks and the proof-based review on any pull
request, posted on it as a comment, inline findings and a commit status,
without AttestMR touching the code. It also lists what model reviews often
miss: queries inside loops (N+1), removed functions that are still called,
and helpers that duplicate existing ones.

```sh
attestmr review --base main --head feature/x --title "..." --description-file pr.md
attestmr review --base origin/main --head HEAD --mr 123 --check   # in CI, posts on PR 123
```

Without an API key, `attestmr check --base main --head feature/x` runs the
model-free part: cheating, the same leads, API breaks and risk. See
[Using AttestMR as a reviewer](review-mode.md).

## 3. Making review comments provable

**For** teams drowning in review-bot comments.

**You get** each comment from CodeRabbit, Copilot or a person turned into a
test that either fails on the branch (proven) or does not (disproven), with
a summary on the merge request.

```sh
attestmr prove-comments <run>
attestmr verify <run>        # after a fix: re-runs the proofs, fails while a defect remains
```

For a pull request AttestMR did not write, `attestmr review --mr <number>`
creates the run these commands use.

## 4. Refactors, performance work and migrations

**For** changes that should not change behaviour, should not slow things
down, or touch the database.

```sh
attestmr equivalence --base main --head refactor/x   # same results on generated inputs
attestmr perf --base main --head perf/x              # slowdowns at p < 0.01 and >= 20%
```

With `[policy.migrations] database = "postgres"` (or `mysql`, `sqlite`,
`sqlserver`), every new migration runs up and down on a real database with
rows in every table; data loss and failed rollbacks block.

## 5. Microservices and monorepos

**For** systems of several services, possibly in different languages, in one
repository or one Maven build.

**You get** each component built and tested with its own toolchain, and
black-box acceptance tests that call the gateway while the other services
run behind it, as they would in production.

`init` detects the components, picks the gateway as `entry_component`, and
turns on `shared_localhost` when the services find each other on
`localhost` (as Spring Cloud does by default). A service the tests do not
need gets `companion = false`. Tests that start their own containers
(Testcontainers) run against a filtered Docker API once their images are in
`container_images`. See [Monorepos](monorepos.md) and
[Services](services.md).

```sh
attestmr doctor --component customers-service   # one component at a time
```

## 6. Evaluating it on your history first

**For** anyone deciding whether to adopt it.

```sh
attestmr backtest --last 100      # replays the model-free checks over merged changes
```

It compares what the checks would have flagged with which changes later
needed a fix or a revert. Shadow mode then runs the full pipeline on real
merge requests without blocking anything; see
[Trying it out](trying-it-out.md).

## 7. Audits and regulated teams

**For** teams that must show how a change was checked and who approved it.

```sh
attestmr evidence <run>     # approvals, checks, policy outcomes (ISO 27001, SOC 2)
attestmr attest create <run> # signed in-toto attestation
```

Team rules in `[[policy.rules]]` (required approvers for paths, licences for
new dependencies, reversible migrations) are enforced on every run.
[Air-gapped mode](air-gapped.md) refuses any connection outside your
network, with local models through Ollama, vLLM or LM Studio.
