# Changelog

All notable changes to this project are documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Added

- A removed effect whose work moved into a function the same change adds
  is marked as moved in `check` output and in the report, and is not
  counted among the rules no test protects.
- A call's cost as the provider reports it (the Claude Code CLI does) counts
  toward budgets and cost reports when `[pricing]` has no entry for its
  model; a configured price still wins.
- `[policy.mutation] parallel` (default 1): mutants and business rules can
  be tested side by side, each in its own copy of the checkout with its own
  services, for suites that run on one core. Rules are checked most costly first (removed checks and
  effects before changed values), and a rule's own tests run on the
  unchanged code only when they fail with the old rule.
- `kind = "claude_code"` providers: reviewers, judge, test author, triage
  and summary can run through the Claude Code CLI, on an API key or a
  Claude subscription. Each call runs in the sandbox with no tools, network
  only to the model endpoint, and Claude Code's own configuration turned
  off. Claude Code and the Anthropic API count as one provider in the
  reviewer and test-author independence checks.
- Agent image for the `claude_code` worker
  (`docker/agents/claude.Dockerfile`, published as `attestmr-agent-claude`),
  and a live test that runs the worker end to end in the sandbox.
- Missing-value and missing-authorization leads: removed null checks,
  lookups that may find nothing used directly (`.get(k).attr`,
  `re.match(...).group()`, `arr.find(...).x`, `findById(id).get()`,
  `FirstOrDefault().X`, `->first()->`), new functions that take the acting
  user and change data without reading it, and new route handlers without
  the authentication most handlers in their file require. On the held-out
  benchmark seeds they add the missing-null-check and missing-auth cases.
- `attestmr hook install` adds a git `pre-push` hook running `attestmr
  check`; it never replaces another hook or writes into `core.hooksPath`.
- In review mode on a merge request, a first review comment with the static
  findings appears within seconds and is replaced by the full report.
- `[sandbox] dependency_cache` keeps package caches between runs, keyed by
  the image, install command, manifests and lock files, written once.
- A PHP sandbox image with the extensions PHP applications commonly need;
  `init` uses it when `composer.json` requires one the `composer` image
  lacks, and passes a PHPUnit configuration that is not at the root.
- The business-rule check says why a rule was not checked (the tests timed
  out with it, it cannot be put back alone, the time budget ran out), and
  runs only the tests that reach each changed function when the impact map
  knows them: on Saleor each check took 13 minutes with every related
  test.
- The rule diff also sees checks deleted outright, JavaScript and
  TypeScript class methods, and same-named functions (`cmp` in several
  `impl`s), paired by their order in the file; a removed null condition
  without an explicit exit counts as a removed null check.
- A lookup stored in a variable and used within a few lines without a
  check (`item = items.find(...)` then `item.price`) is a missing-value
  lead.
- `init` reads the JDK from `maven-compiler-plugin`'s `<source>` and
  `<target>` too (Broadleaf Commerce targets 17).

- Business rules a change alters inside existing functions are listed:
  checks removed, boundaries (`>` and `>=`) swapped, values and thresholds
  changed, conditions rewritten, defaults changed, errors changed and
  effects (save, send, audit, validate, ...) no longer called. The mutation
  step puts each back to its old version alone and runs the related tests,
  and the report says which changed rules no test notices. On by default
  (`[policy.mutation] rules`), also with mutation testing off.
- A map of who depends on the changed code: each changed function's call
  sites, callers up to three levels, the entry points that reach it
  (routes, controllers, jobs, commands) and the tests that reach it. The
  report and `attestmr check` list changed functions no test reaches.
- The reviewers' context is built from that map and packed in priority
  order (changed code, impact, call sites, called contracts), each part
  within its share of the budget, with a note of what did not fit. It reads
  only the files that name the changed functions instead of walking the
  repository.
- Leads for SQL built by interpolating or concatenating a value without a
  placeholder, and for file access whose path joins a function's parameter
  without a check that it stays in its folder, in every supported
  language. On the held-out benchmark seeds, SQL injection caught went from
  4 of 9 to 9 of 9 and path traversal from 0 of 9 to 9 of 9, with no new
  false positives on clean merge requests.
- SQLAlchemy relationships loaded on access are reported when read in a
  loop, unless `joinedload`, `selectinload`, `subqueryload` or
  `contains_eager` loaded them.
- `/attestmr review` can be asked by the merge request's own author, not
  only by approvers.

### Fixed

- The report's cost table counts cache reads and writes as input tokens, in
  their own column too; with prompt caching, input tokens alone read as
  almost zero.
- The egress proxy refuses internal IPv4 addresses reached through IPv6
  translation (NAT64 `64:ff9b::/96` and `64:ff9b:1::/48`, 6to4, IPv4-compatible
  addresses), site-local IPv6, and reserved IPv4 ranges (192.0.0.0/24,
  198.18.0.0/15, 240.0.0.0/4).
- Containers that tests start through the filtered Docker API can no longer
  choose a log driver that ships their output off the machine (syslog,
  gelf, fluentd, cloud drivers); only `json-file`, `local` and `none` are
  kept.
- A null check rewritten (`id != null` to `getId() != null`) or narrowed
  (`!$path || $path === '/'` to `!$path`) on the lines the change edits is no
  longer reported as removed; an older check elsewhere in the function does
  not count.
- The model independence checks match a model's other names (`sonnet` and
  `claude-sonnet-5-5`, router prefixes, `[1m]`), and a coding agent with no
  model set counts as its CLI's default family.
- A failed Claude Code login is reported with its reason (for example
  an invalid token) instead of as the error `success`.
- The sandbox's `/tmp` allows native libraries to load and `/home` is
  writable, so build and test steps no longer set `JAVA_TOOL_OPTIONS`, whose
  notice every JVM printed and broke tests comparing a child JVM's output
  (Broadleaf Commerce's `MvelHelperTest`).
- Large changes are much faster to check: a 3,303-file Broadleaf commit
  went from 64 to under 20 seconds, and the impact map stops following very
  common names and deep caller chains within a time budget. File contents
  are read in one batch, function ends are found without rescanning the
  file per function, and ORM entity patterns are compiled once.
- `init` allows the package repositories a build declares (Maven
  `<repository>`, Gradle `maven { url }`, Composer `repositories`, `.npmrc`
  registries, pip and uv indexes) during installs; Broadleaf Commerce
  needs its own Maven repository. Maven's offline resolution skips
  `org.eclipse.m2e:lifecycle-mapping`, an Eclipse-only placeholder that
  no repository serves.
- Removing `@TestFactory` from a `void` helper, which JUnit never runs as a
  test, is no longer reported as a deleted test (Broadleaf Commerce).

- In an application (a service is started or a web framework is used), a
  removed function or class is a breaking change only if code still uses
  its name, and code-level signature changes are left to the build, tests
  and leads; HTTP, OpenAPI and GraphQL breaks still block. A real Saleor
  commit that dropped an unused class was blocked as breaking.
- Python projects with a `uv.lock` install exactly the locked versions
  (`uv export` then `pip install --no-deps`); pip's own resolution failed on
  projects that rely on uv's overrides.
- pip's temporary files and cache use the checkout instead of the sandbox's
  small `/tmp`, which a large project's wheels filled.
- With `test_scope = "related"`, the coverage run uses the narrowed test
  command instead of the whole suite, lint commands check the changed
  files, and pytest selects test modules that import the changed module
  rather than every test naming its last part (Saleor: 16 test files instead
  of the 200-file cap).
- Linters no longer check the dependencies and caches AttestMR installs in
  `.pg-*` folders of the checkout.
- A hidden test or proof that fails at run time on a name nobody defined
  (`undefined method`, `Call to undefined function`, `isn't defined`) is
  a broken test, not a failing one: hidden-test validation drops it unless
  the name is the contract's, and a review proof built on it is discarded.
- New lint and type-check suppressions are one notice per file, and those
  naming the rule they silence are low severity.
- Install and build failures of native tests and proofs show the tool's
  output, not an empty message.
- Large repositories: the cheating detector and the leads read only the
  files a change needs, in one `git cat-file --batch`, instead of every file
  up to a size cap, past which files were ignored; removed-function lookup,
  the caller graph and history no longer grow with the repository's size
  times the change's. A 15,000-line change to Saleor went from over ten
  minutes to 18 seconds.
- False alarms found on Saleor, Broadleaf and Magento history: a new field
  read from an input (`"key" in data`, `.get("key")`) counted as a special
  case; literals in field names were not matched against the code that
  defines them; a helper's `return` inside a test counted as the test
  returning; a dropped `call_count == 1` next to `assert_called_once_with`
  counted as weakening; a test deleted with the function it tested blocked
  (now reported as low); a query in a loop's header, seeding scripts and
  migrations, `EntityManager.unwrap`, same-named class methods and Python
  3.12 generic functions gave leads.
- Removed-function leads cover Python, Ruby, PHP, JavaScript and
  TypeScript, where nothing else reports them before run time; compiled
  languages report them in the build, and interface redeclarations made
  them noisy.
- The filtered Docker API for tests no longer reports the host: engine
  information shows the test's limits, and image listings and inspection
  only the allowed images.
- Migration reports named Postgres whatever the database was.
- Test-cheating checks outside Python, TypeScript and Rust catch an exact
  assertion replaced by an existence check (`isEqualTo` to `isNotNull`,
  `assertEquals` to `assertNotNull`, and their xUnit, PHPUnit, RSpec and
  XCTest forms) and fully qualified skip annotations
  (`@org.junit.jupiter.api.Disabled`).
- A CI change blocks only when it weakens a check: a new `|| true`,
  `continue-on-error`, `allow_failure` or skipped tests on a step that runs
  tests, lint or another check, or a removed check. Version bumps, new jobs
  and tolerant diagnostic steps are shown without blocking. On two real
  Spring projects this took the false alarms over 60 past changes from 5
  to 0 and from 16 to 0.
- Zero-width joiners inside Persian, Arabic and Indic words are spelling,
  not hidden characters, in the manipulation check and in prompt cleaning.
- Generated configurations allowed only Python, npm and Rust registries, so
  installs failed for Java, Go, .NET, PHP, Ruby, Dart and Swift projects.
- Gradle wrapper downloads (now GitHub release assets), JVM native
  libraries on the non-executable /tmp, the Maven wrapper's home directory
  and the maven image's MAVEN_CONFIG broke Java builds in the sandbox.
- Detection missed Java sources in deep package folders.
- `perf`, `equivalence`, `proof run` and `doctor` no longer need provider
  API keys.

### Added

- Leads for calls that pass fewer positional arguments than a changed
  Python, JavaScript or TypeScript function now needs.
- `init` reads the Python release a project requires (`requires-python`,
  `.python-version`), installs test extras and uv dependency groups, finds
  Compose files under `.devcontainer/`, `docker/`, `deploy/` and `dev/`, and
  builds C# test projects when there is no solution file.
- `[policy.quality] test_scope = "related"` runs only the tests that name
  the changed code, for large suites.
- Leads for Magento repositories, models and collections, DAO `read`
  methods, Hibernate sessions, and JPA entities used through their
  interfaces (`Order` for `OrderImpl`).
- Review mode fetches the merge request through the forge's API (head and
  base, from forks too) on GitHub, GitLab, Bitbucket and Azure DevOps, so
  `pull_request_target` workflows, `/attestmr review` comments and the
  webhook server can review it. The server keeps a checkout per repository
  and reviews one push of a merge request at a time.
- `/attestmr review` reviews a merge request again, for listed approvers.
- The review comment records which findings it posted, so later reviews
  need no stored state.
- JPA mappings on getters and in `orm.xml` are read, and Spring Data list
  queries on entities with `EAGER` single associations are listed as
  N+1 leads unless they fetch them.
- Lazy-loading leads read the ORM mapping: Hibernate/JPA associations
  (Java and Kotlin, respecting `EAGER`, `@BatchSize`, `SUBSELECT`,
  `JOIN FETCH`, `@EntityGraph`), Entity Framework lazy-loading proxies
  (unless `Include`) and Eloquent relations (unless `with`). Also queries
  in Python comprehensions, and whole-table loads (`findAll()`,
  `Model.objects.all()` evaluated, `Model::all()`, `SELECT *` without
  `WHERE`).
- Review mode keeps one review comment per merge request, edited on every
  push, lists findings resolved since the last review and does not repost
  inline comments. Every forge client can edit a comment.
- `[policy.review] review_merge_requests` reviews every merge request
  AttestMR did not open, from `attestmr ci-event` on GitHub and GitLab
  (opened, reopened, ready or pushed; drafts with `review_drafts`).
- Reviewers skip lock files, vendored and build folders, minified bundles
  and generated code, plus `[policy.review] ignore` globs; the report
  lists them.
- `attestmr review`: the checks and the proof-based review on a change
  someone else wrote, with the merge request's title and description as the
  spec. Nothing is coded or pushed; with `--mr` the report, inline findings
  and a commit status go onto that merge request.
- Leads for what model reviews often miss, from a static scan of the
  changed lines: database and remote calls inside loops (N+1) and lazy
  loads in Django and Rails loops, removed functions still called, and new
  helpers named like existing ones. They appear in the report and in
  `attestmr check`, and reviewers are asked to prove them.
- Reviewers get a map of the repository's structure and are told to skip
  style and speculation, and to check performance, existing callers and fit
  with the codebase.
- Book pages on what makes AttestMR different, use cases with the commands
  for each, and the architecture (crates, sandbox, trust boundaries).
- `[project] shared_localhost`: the tests, services and components of a run
  share one network namespace, so settings that reach a database or config
  server on `localhost` work unchanged. `init` turns it on when the
  settings point at `localhost` and no two services share a port.
- `companion = false` keeps a component out of the system started for
  black-box tests.
- `init` gives Maven modules without a port of their own the Spring Cloud
  defaults (8761 for Eureka, 8888 for a config server) or a free one.
- Migration proofs on SQL Server, once `accept_license = true` accepts the
  image's licence. `init` recognises SQL Server projects.

- `init` finds the Spring Boot application modules of a root Maven build
  and makes each a component built, tested and started from the root.
- Black-box hidden tests of a system of services: the tests call
  `[project] entry_component` (detected for gateways), and every other
  serving component runs next to it under its own name.
- Hidden acceptance tests in the project's own language and framework for
  Java, Kotlin, Go, Rust, C#, PHP, Ruby, Dart and Swift. Each test must fail
  on the base branch before it is sealed, and runs as its own file against
  the coder's branch. The proof runner moved to `attestmr_spec::native` so
  both use it.
- Tests that start their own containers (Testcontainers) run in the sandbox.
  They talk to a filtered Docker API, never the real socket: only the images
  in `[project] container_images` (detected by `init`), confined containers
  on the test's own network, removed when the command ends.
- `attestmr doctor`: installs, builds and tests every component in the
  sandbox with its services and names failing commands and tests, without
  calling a model.
- `attestmr init` writes the package registries of the detected languages,
  the JDK image a Java build pins, and Compose databases, caches and
  brokers as services.
- Large merge requests are reviewed in parts, one per component or
  top-level folder, above `policy.review.max_diff_chars`.
- Mutation testing on large suites runs only the related tests per mutant
  (Maven, Gradle, go test, pytest, Jest, Vitest), with
  `policy.mutation.scope = "all"` to run everything.
- Monorepos: `[[project.components]]`, detected by `attestmr init` from
  folders with their own build. Each touched component is built and tested
  with its own toolchain; review proofs run in the component holding them;
  refactor and performance proofs run on the component's folder.
- Review proofs in every language: a test in the project's own framework
  (JUnit, go test, cargo test, xUnit, PHPUnit, RSpec, dart test, XCTest),
  compiled and run with its own build and services. Only a failure the
  test framework reports counts; build and runner failures do not.
- Databases, caches and brokers run next to the tests, from `[project]
  services` or a Compose file: for the project's tests, mutation testing,
  hidden tests and API calls. They start before the application and are
  polled until ready.
- A run uses the base branch's `attestmr.toml` and Compose file, so a
  merge request cannot switch checks off or change images for its own
  check.
- Go builds keep GOPATH under the work directory, which new module
  checksums need.
- Go, Java, Kotlin, PHP, C#, Swift, Dart, Ruby and C/C++: default images,
  registries, package caches and test conventions, used by the cheating
  detector's text rules.
- `attestmr init` detects languages, build tools and frameworks (Spring
  Boot, Laravel, Next.js, Django, FastAPI, Flask, Rails, ASP.NET Core,
  Flutter, Android, Gin, Axum and more), and writes their install, build,
  test and serve commands, sensitive paths and migration folders. It notes
  what the Linux sandbox cannot run (iOS apps, Android instrumented tests).
  `--no-detect` writes the plain template.
- Kotlin, C#, Dart, Ruby (YARD or Sorbet types) and Swift in the refactor
  check and performance timing.
- PHP, Java and Rust in the refactor check and performance timing; Go
  structs, pointers, named types and methods; a function whose body only
  lost lines counts as changed.
- `policy.api.headers` gives old-client API calls test credentials from
  the environment, for endpoints behind authentication.
- Go in the refactor check and performance timing, through a test file
  generated into the function's package; JavaScript and TypeScript in
  performance timing.
- Breaking OpenAPI changes are shown on the running service: an old
  client's call, built from the old document, works on the old code and
  fails on the new.
- Migration proofs on MySQL/MariaDB and SQLite as well as Postgres;
  `attestmr init` detects the application's database.
- Flaky tests are found per test: failing test names are read from the
  output of pytest, Go, Cargo, Maven, Gradle, Jest, Vitest, PHPUnit,
  dotnet, RSpec, XCTest and Flutter, so a test that fails every rerun
  still blocks even when a flaky one fails beside it.
- Hidden tests of command-line programs in every language: the program
  runs in its own image behind a small bridge the tests call.
- `attestmr spec update` lists the code and tests each changed requirement
  touches, through the interface contract, as the follow-up plan.
- Incremental re-checks: after a push, scanners and the model review look
  only at files whose change differs; earlier findings on the other files
  carry over (`policy.review.incremental`).
- Performance regressions: changed Python functions are timed on both
  versions in alternating runs; a slowdown is reported only at p < 0.01 and
  20% or more (`policy.performance`, `attestmr perf`).
- Personal data flows: personal fields reaching logs, analytics, outgoing
  requests or caches on new lines are listed and handed to the reviewers
  to prove.
- `attestmr prove-comments`: other reviewers' comments become tests run in
  the sandbox and are labelled proven, disproven or not provable.
- Team policy as code (`[[policy.rules]]`: path-based approvals, licences
  for new dependencies, rollback for migrations) enforced in the report,
  and `attestmr evidence` for ISO 27001 and SOC 2 change-management audits.
- Signed attestations: `attestmr attest create` signs an in-toto Statement
  (DSSE, Ed25519) of a run's authors, checks, results and approvals;
  `attest verify` checks it. Merge request approvals are now recorded.
- Flaky tests: a failing test command is rerun up to twice; one that then
  passes is reported as flaky and does not block.
- Breaking API changes: OpenAPI, GraphQL and exported-symbol diffs; they
  block unless the spec asks for a breaking change.
- Incidents after merge: `attestmr incidents sentry` and `incidents add`
  blame failing lines to the run that introduced them and record whether
  AttestMR had flagged them; `attestmr stats` reports flagged and missed.
- Canary bugs (`policy.review.canary_rate`): a known bug is planted in a
  copy of the change and reviewed the same way; `attestmr stats` reports
  the catch rate on this code base. The bench's defect injector moved into
  `attestmr-analysis` for this.
- Database migration safety: static rules for SQL, Django, Alembic, Rails,
  Laravel, EF Core, Knex and TypeORM migrations (data loss, renames, type
  changes, NOT NULL without default, locking indexes, unbounded writes,
  irreversible), and with `policy.migrations.database = "postgres"` each
  new SQL migration runs up and down on a real Postgres with synthetic
  rows; failures and data lost on rollback block.
- Refactor equivalence: when the spec promises unchanged behaviour, changed
  Python, JavaScript and TypeScript functions are called with generated
  inputs on the old and new code; the first differing input blocks the
  merge request as a proof. Also `attestmr equivalence --base --head`.
- `attestmr backtest`: the model-free checks replayed on recent merged
  changes, compared with which changes later needed a fix or revert (by
  blame on the fix). Shadow mode (`policy.shadow`) runs everything but
  blocks nothing: no comments, a passing status that says what would have
  blocked, and a draft that stays a draft.
- Air-gapped mode (`[privacy] air_gapped = true`): the configuration is
  refused if any model, forge, agent or registry host is public, every HTTP
  client resolves names through a guard that refuses public hosts, and the
  report names the self-hosted models used.
- Hidden acceptance tests for services in any language: black-box Python
  tests against the HTTP endpoints, with the service built in its own image
  and served from a second container on a private network.
- A built-in mutator for languages without a mutation tool: operator flips
  on changed lines, with build failures counted as invalid.
- Dependency checks for Go modules, Maven Central (Maven and Gradle),
  Packagist, NuGet, pub.dev and RubyGems: manifests are parsed and new
  packages looked up, so invented names block the merge request.
- `REVIEWER_MANIPULATION`: text in a change addressed to the reviewer, and
  invisible, direction-override or tag characters, are reported as a
  blocking finding and replaced in reviewer prompts.

- `attestmr verify` re-runs proven findings' proofs on the work branch's
  current head; a fixed defect stops blocking. The GitHub Action takes
  `command: verify`.
- `attestmr spec update` starts a follow-up run for edited documents, writes
  `SPEC_DIFF.md`, and reuses hidden tests of unchanged requirements.
- A judge gate on hidden tests: before sealing, the judge model checks that
  each test checks its criterion; unfaithful tests are rewritten once, then
  dropped (`policy.hidden_tests.judge_tests`).
- `attestmr estimate <run>`: expected and upper model cost of the remaining
  steps, from past runs or assumed token counts. `run resume` asks before
  starting when the upper estimate passes the run budget.
- Bitbucket Cloud and Azure DevOps forges: draft pull requests, inline
  comments, build statuses, reviewers and thread resolution. Neither client
  can merge or complete a pull request.
- A `gemini_cli` worker for Google's Gemini CLI, with an agent image whose
  system settings keep the repository's own hooks, MCP servers, extensions
  and skills from running.
- `attestmr check --base --head`: the model-free checks (test cheating and
  risk) on any branch; fails on a blocking cheating finding.
- The cheating detector reports an exact check loosened into a range check
  (`== 16500` to `> 0`); high when the bound is 0 or -1.
- A demo repository in `examples/demo-invoices` with an honest and a
  cheating branch.
- Semantic search for incident memory through any OpenAI-compatible
  `/embeddings` endpoint, local ones included, fused with the keyword index
  (`[memory.embeddings]`).
- A read-only team page at `/` on `attestmr serve`: runs, reports, steps,
  specs and event logs, over the token-protected API. Run status now
  includes the run's model cost.
- `attestmr-bench run --only/--limit` to pick merge requests.

### Fixed

- A test that returns early under a condition (a skip when Docker or an
  opt-in variable is missing) is reported at medium, not high; an
  unconditional early return stays high. Found by backtesting this
  repository.
- The reviewer-manipulation rule no longer reads binary files or treats the
  phrase "system prompt" as an attack, and Rust `*_tests.rs` files are no
  longer taken for tests.
- `sandbox.egress_proxy_image` defaults to this release's attestmr image, so
  scanners and dependency installation work without extra setup; `""`
  turns them off.
- The egress proxy container exited at once when its image had its own
  entrypoint, so every step that needs a package registry failed.
- Security scanners report only findings on lines the change added, not
  problems already in the touched files.

## [0.1.0] - 2026-12-01

First release.

### Added

- **Core**
  - A resumable pipeline state machine with an append-only event log.
  - SQLite and Postgres storage.
  - Budgets per run and per step.
  - Secret redaction in logs, events and reports.
  - `attestmr.toml` with a published JSON schema and a generated
    configuration reference.
- **Model providers**
  - The Anthropic Messages API and OpenAI-compatible APIs, with presets for
    OpenAI, Google Gemini, DeepSeek, Moonshot Kimi, OpenRouter, Ollama,
    vLLM and LM Studio.
  - Structured output with validation and retries.
  - Cost tracking.
  - Prompt hygiene for untrusted content.
- **Sandbox**
  - Docker or Podman with the network off, a read-only root filesystem, no
    capabilities, a non-root user and resource limits.
  - An allow-listing egress proxy for dependency installation.
- **Ingestion and specs**
  - Markdown, text, PDF, Word and HTML documents, in English and Bangla.
  - Requirement extraction with open questions, contradictions and
    flagged injection attempts.
  - Interface contracts.
  - Spec approval from the CLI, the editor or merge request comments.
- **Hidden acceptance tests**
  - Written by a different model from the spec alone.
  - Validated against a stub, linted, and sealed with age.
  - Run with feedback limited to the requirement that failed.
- **Workers**
  - Headless Claude Code, Codex CLI and OpenCode adapters, plus a generic
    command adapter.
  - Claude Code with an API key, or with your own Claude subscription token
    with the repository's Claude Code configuration switched off.
  - OpenCode provider settings for local models and custom endpoints.
  - A worktree per run, and guardrails after the agent exits.
- **Quality**
  - Visible tests with changed-line coverage.
  - A tree-sitter cheating detector for deleted, skipped and weakened
    tests, special-cased inputs, swallowed errors, tampered configuration,
    hard-coded outputs, and the gap between visible and hidden tests.
  - Diff-limited mutation testing.
- **Security**
  - Semgrep, gitleaks, OSV-Scanner and language linters, normalized to
    SARIF.
  - Package existence, age, popularity, typosquat, install-script and
    license checks.
  - Advisory triage and a configurable gate.
- **Review**
  - Blind review by two model families, with executable proofs verified
    in the sandbox.
  - Debate and tiers (PROVEN, AGREED, DISPUTED).
  - A bounded fix loop and optional regression tests.
- **Risk**
  - A risk score from blast radius, sensitive paths, history, change shape
    and gate findings.
  - Risk-based routing and CODEOWNERS approvers.
  - Incident memory.
- **Forges**
  - GitHub (token or GitHub App, including Enterprise Server) and GitLab
    (gitlab.com and self-managed) clients with no merge operation.
  - Draft merge requests with a regenerated report, inline comments, a
    commit status (a check run with a GitHub App) and approver requests.
  - Code owners read from the forge's CODEOWNERS when the checkout has
    none.
  - Optional follow-up merge requests that add the hidden tests as a
    permanent acceptance suite after approval.
  - A behaviour summary in English and Bangla.
- **Server and CI**
  - `attestmr serve` with verified, deduplicated webhooks for both forges,
    a JSON API, health and metrics.
  - A GitHub Action and a GitLab CI component.
  - `attestmr ci-event`.
- **Learning**
  - Verdict capture from commands, reactions, resolved review threads,
    later commits and merge, on demand and on a schedule.
  - Precision with Wilson intervals.
  - Muting of low-precision unproven categories (never proven findings).
  - Reviewer preference.
  - Repository conventions that need approval.
  - `attestmr stats` with an HTML report.
- **VS Code extension**
  - Runs, spec (including SPEC.md) and report views.
  - Inline answers and spec approval.
  - Local proof runs.
  - Diagnostics.
  - Local (CLI) and team (server) modes.
- **Benchmark**
  - `attestmr-bench` with a pinned corpus of eight repositories, a seeded
    defect injector, clean merge requests, 15 feature tasks (five in
    Bangla), six systems, and bootstrap confidence intervals.
  - Offline results for the deterministic gates.
- **Release**
  - Binaries for Linux, macOS and Windows with shell and PowerShell
    installers, checksums and build provenance.
  - Container images on GHCR.
  - Crates on crates.io.
  - The extension on the VS Code Marketplace and Open VSX.

[Unreleased]: https://github.com/neuroxyz/AttestMR/compare/v0.1.0...HEAD
[0.1.0]: https://github.com/neuroxyz/AttestMR/releases/tag/v0.1.0
