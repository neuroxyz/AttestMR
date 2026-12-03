# What makes AttestMR different

Coding agents write code quickly; the bottleneck has moved to knowing
whether that code does what was asked and nothing else. Most tools answer
with another model's opinion. AttestMR answers with things that run.

## Evidence instead of opinions

- **A blocking comment needs a proof.** A reviewer's claim blocks the merge
  request only with a test or script that fails on the branch, passes on
  the base for a regression, fails three runs out of three, and matches the
  requirement it cites. Claims without proof become non-blocking
  questions. Review noise drops because opinions cannot block.
- **It reviews code it did not write.** `attestmr review` runs everything
  on any pull request and posts what it proved, so it works as a reviewer
  for code from people or other agents.
- **It looks where model reviews do not.** A static scan flags queries and
  remote calls inside loops (N+1), removed functions that are still called
  and helpers that duplicate existing ones, and reviewers get the call sites
  and a map of the repository's structure.
- **A rule that changed with every test still passing is shown.** Each
  business rule a change alters (a threshold, a boundary, a check, an
  error, a save or audit call) is put back to its old version alone and the
  tests run again. When they still pass, the report says no test notices,
  next to the routes, jobs and tests that reach the changed function.
- **Other reviewers' comments can be proven too.** `prove-comments` turns
  comments from CodeRabbit, Copilot or a colleague into proven or disproven
  findings.
- **Refactors, performance and migrations are measured, not judged.**
  Changed functions are called with generated inputs on both versions,
  timed with a statistical test, and migrations run up and down on a real
  database with rows in every table.

## An exam the agent cannot see

The acceptance tests are written by a different model from the approved
spec alone, before any code exists. Each one must fail before the change
(on a do-nothing stub, or on the base branch), so it tests something. They
are sealed with age outside the repository and run in a sandbox the agent
cannot see. After a failure the agent learns only which requirement failed.
An agent cannot fit its code to tests it never sees.

The exam works on real systems: Python and TypeScript functions, HTTP and
CLI behaviour in every supported language, tests in the project's own
framework for Java, Kotlin, Go, C#, PHP, Ruby, Rust, Swift and Dart, and
black-box tests through a gateway with the rest of the system running
behind it.

## Cheating is detected, not trusted away

Agents under pressure delete or skip tests, loosen assertions, special-case
the test inputs or edit the CI config. AttestMR compares base and head with
syntax trees and blocks on high-severity patterns. `attestmr check` does this
with no model and no API key, on any branch, from any agent.

## It works with what you already have

- **Any agent:** Claude Code, Codex CLI, OpenCode or any command-line agent,
  headless, each on its own worktree.
- **Any models:** hosted or local, with different families for the coder,
  the test author and the two reviewers.
- **Any forge:** GitHub, GitLab, Bitbucket, Azure DevOps.
- **Your real setup:** `init` and `doctor` work out how to install, build and
  test each component, start its databases and brokers, run Testcontainers
  safely, and start a whole system of services the way developers run it.

## Built for teams that must answer for changes

- **People merge.** No forge client has a merge operation, and a test
  checks that none appears.
- **Everything is on the record.** Every decision is an event in an
  append-only log. Reports, ISO 27001 and SOC 2 evidence, and signed in-toto
  attestations are built from it.
- **Air-gapped when needed.** With local models, no byte leaves your
  network, and the configuration is refused if it would.
- **Business documents in, in two languages.** Specs come from documents in
  English or Bangla, and text that tries to instruct a model is shown to the
  approver, never obeyed.

## What it is not

- Not a coding agent or an editor: it drives agents and checks their work.
- Not a replacement for human review: it makes that review shorter and
  better informed, and a person always decides.
- Not proof of correctness: it finds what its tests, proofs and scanners can
  find. The [limitations](https://github.com/neuroxyz/AttestMR#limitations-and-roadmap)
  are listed openly, with benchmark numbers including what it misses.

For how it compares with specific tools, see
[Related tools](https://github.com/neuroxyz/AttestMR#related-tools).
