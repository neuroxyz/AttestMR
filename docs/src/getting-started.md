# Getting started

## Install

Download a release from the project's releases page. Installers are
provided for Linux and macOS (shell) and for Windows (PowerShell), with
checksums and build provenance.

On Linux or macOS:

```sh
curl --proto '=https' --tlsv1.2 -LsSf https://github.com/neuroxyz/AttestMR/releases/latest/download/attestmr-cli-installer.sh | sh
```

You also need Docker or Podman: every agent, test, scanner and proof runs
in a container.

## Configure

```sh
attestmr init           # commented attestmr.toml in the current directory
attestmr doctor         # install, build and test every component in the sandbox
attestmr seal keygen    # prints a key for ATTESTMR_SEAL_KEY
```

`init` detects the languages, build tools, frameworks, monorepo components,
the JDK a Java build pins and the Python release a project requires (with
the full image, which has a compiler for dependencies that ship as source),
test dependencies (extras and uv dependency groups; a `uv.lock` is installed
exactly as locked), the package registries
installs need (including repositories the build declares: Maven and Gradle
repositories, Composer repositories, `.npmrc` registries, pip and uv
indexes), the PHP extensions `composer.json` requires and a PHPUnit
configuration outside the root, and the databases, caches and brokers in a
Compose file (at the root or under `.devcontainer/`, `docker/`, `deploy/`
or `dev/`). `doctor` then runs
installation, the build and the tests of every component in the sandbox,
with those services, and names any command or test that fails. It calls no
model and needs no API key: run it until it says `ready` before the first
real run. Typical fixes:
- an environment variable that points the application at a service
  (`[project.env]`);
- a test that starts its own containers: list its images in
  `container_images` (see [services](services.md#tests-that-start-containers-testcontainers));
- settings that expect services on `localhost`: `shared_localhost = true`
  (see [services](services.md#shared-localhost));
- in a system of services, one that needs real credentials to start:
  `companion = false` on that component (see [monorepos](monorepos.md)).

In `attestmr.toml`, give each role a provider:
- `coder`;
- `test_author`;
- `reviewer_a` and `reviewer_b` (different model families);
- `judge`;
- `triage`;
- `summary`.

API keys are read from the environment variables you name, never from the
file.

A provider with `preset = "gemini"`, `"deepseek"`, `"kimi"`, `"openai"`,
`"openrouter"`, `"ollama"`, `"vllm"` or `"lmstudio"` needs only a model id.
The preset fills in the endpoint, the key variable and the JSON mode. The
coding agent and the review roles can use your own Claude subscription
through Claude Code; see [Worker adapters](workers.md).

## A first run

```sh
attestmr ingest docs/requirements/export.md --repo .
attestmr spec show <run>                       # read SPEC.md
attestmr spec answer <run> REQ-002 -- "CSV, comma-separated"
attestmr spec approve <run>
attestmr run resume <run>                      # hidden tests, coding, checks, review
attestmr report <run>                          # the merge request report
```

`attestmr estimate <run>` shows what the remaining steps should cost in
model calls: from what past runs here spent per requirement once there are
three of them, from assumed token counts and your `[pricing]` table before
that. With `policy.budgets.max_usd_per_run` set, `run resume` asks before it
starts a run whose upper estimate passes the budget (`--yes` skips the
question; without a terminal it refuses).

When the documents change later, start a follow-up run instead of a new one:

```sh
attestmr spec update <run> docs/requirements/export-v2.md
```

It writes `SPEC_DIFF.md` (added, changed and removed requirements) next to
the new spec, with the code and tests each changed or removed requirement
touches: its functions and HTTP routes from the old spec's interface
contract, located in the repository, and the tests that mention them or the
requirement id. That list is the follow-up plan; the new run carries it
out once the spec is approved. After approval, requirements that did not change keep their
sealed hidden tests; only the added and changed ones get new tests. A parent
run still waiting for approval is cancelled.

With a `[forge]` section, the last step pushes the branch and opens a draft
merge request instead. [CI](ci.md) runs the same commands from merge
request labels and comments.

## Other ways to use it

Not every team starts from a document. [Use cases](use-cases.md) covers
checking branches from any agent with no API key (`attestmr check`),
proving other reviewers' comments, refactor, performance and migration
proofs, microservices, a backtest on your history, and audit evidence.

## Faster repeat runs

Each run installs dependencies in a fresh checkout. With

```toml
[sandbox]
dependency_cache = true
```

the package caches an install fills (pip, uv, npm, Maven, Gradle, Composer,
Go) are kept under the data directory and copied into the next checkout
with the same image, install command, manifests and lock files. An entry is
written once and never changed. Code that runs during installation (a
`setup.py`, a build script) could write into the entry its run creates, so
turn this on where merge requests come from people the team trusts.

## Before pushing

`attestmr hook install` adds a git `pre-push` hook that runs
`attestmr check` on each branch you push, from where the remote branch was
(or, for a new branch, from where it left the remote's default branch).
Test-cheating findings stop the push; the leads, changed business rules and
who depends on the change are printed. The hook steps aside when
`attestmr` or `attestmr.toml` is missing.

It never replaces a `pre-push` hook it did not write, and it does not write
into a `core.hooksPath` folder, which may be shared by every repository on
the machine: add `attestmr check --base <remote branch> --head HEAD` to
that hook instead. `attestmr hook uninstall` removes only its own hook.
