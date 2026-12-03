# Use cases and how to use them

Each section says who it is for, what you get, and the commands. All of them
start with the same setup:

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
