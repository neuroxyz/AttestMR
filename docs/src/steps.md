# Pipeline steps

| Step | What it does | Blocks the MR when |
|---|---|---|
| `ingest` | Parses documents and extracts requirements, an interface contract and non-goals. Records contradictions, open questions and flagged injection attempts. | — |
| `spec_approval` | Waits for an approver. The approved spec is hashed and frozen. | not approved |
| `hidden_tests` | A model other than the coder writes tests from the spec. Each must fail against a stub, and the judge model (when it differs from the author) must agree it checks its criterion. Survivors are sealed with age. | — |
| `code` | Runs the configured agent in a sandbox on its own worktree, then applies guardrails. Retries with limited feedback if hidden tests fail. | hidden tests fail |
| `test` | Runs the repository's own test, lint and type-check commands, and measures coverage of changed lines. Asks the agent for tests if coverage is low. | tests fail |
| `cheat_check` | Compares base and head with tree-sitter for [cheating patterns](cheating.md). | a high-severity finding |
| `security` | Runs scanners and dependency checks, reporting only new findings. A model gives a triage note, but never drops a finding. | a finding at a blocking severity |
| `risk` | Scores the change and picks a review route. See [Risk and routing](risk.md). Also scans the changed lines for what reviews often miss (queries and remote calls in loops, removed functions still called, duplicated helpers) and hands them to the reviewers as leads. | — |
| `mutation` | Mutates changed lines and runs visible and hidden tests against the mutants. Also puts back each business rule the change alters, one at a time, to show which no test notices (on by default, even with mutation testing off). | — (reported) |
| `review` | Blind review by two models, with [proof](proofs.md) verification and debate. Proven defects go back to the coder, up to a configured number of rounds. | a proven finding |
| `open_mr` | Pushes the branch and opens a draft merge request with the report and inline comments. Sets the commit status, requests approvers, and marks the MR ready only when nothing blocks. | — |
| `learn` | Records what was posted, so later [verdicts](learning.md) can be inferred. | — |

In [review mode](review-mode.md) (`attestmr review`), the run starts at
`test` on a branch someone else wrote: there is no `ingest`, approval,
`hidden_tests` or `code`, no fix loop, and `open_mr` comments on the
existing merge request instead of opening one.

## Keeping the hidden tests

With `[policy.hidden_tests] publish_after_approval = true`, approval or
merge opens a follow-up draft merge request. Approval means a GitHub review
approval, or a GitLab merge request that all required approvers have
approved. The follow-up adds the hidden tests under `acceptance/` as a
permanent acceptance suite. This happens once per run;
`attestmr acceptance publish <run>` does the same by hand.

Steps can be turned off where it makes sense, for example
`[policy.hidden_tests] enabled = false` or `[policy.mutation] enabled =
false`. The report says what did not run.

## Large merge requests

A diff larger than `[policy.review] max_diff_chars` (120,000 characters by
default) is reviewed in parts: files are grouped by component, or by
top-level folder when there are none, and each part goes to the reviewers
with the same spec, related code and earlier findings. Findings are merged
and numbered once. Each part costs a review, so the cost estimate before a
run and the budget apply as usual; the step output says how many parts
were reviewed (`parts_reviewed`).

## Tests on large suites

`[policy.quality] test_scope = "related"` narrows the repository's test
commands the same way mutation testing does (below), for suites too slow to
run in full on every push. The coverage run follows the same tests, and lint
commands that take paths (ruff, flake8, pylint, ESLint, Biome, RuboCop)
check the changed files only, so problems the code base already had do not
fail every merge request. The report says when only related tests ran.
Unrecognised runners run everything.

For pytest, the related tests are the test modules that import a changed
module: by its dotted path, its last two parts (`order.utils`, also through
relative imports such as `from ....order.utils import`), or relatively from
inside the same package. Fixture modules and `conftest.py` are not passed as
tests.

## Mutation testing on large suites

Each mutant needs a test run. On a large suite only the tests related to
the change can run once per mutant, and they are the ones expected to
catch it, so by default (`[policy.mutation] scope = "related"`) the test
command is narrowed:

| Runner | Narrowed to |
|---|---|
| Maven, Gradle | the test classes that name a changed class (`-Dtest=`, `--tests`) |
| `go test` | the changed packages |
| pytest | the test files that name a changed module |
| Jest | `--findRelatedTests` with the changed files |
| Vitest | `vitest related` with the changed files |

When the runner is not recognised or no related test is found, the whole
suite runs. The report says which (`tests: related` or `all`); a surviving
mutant then means the related tests missed it. `scope = "all"` always runs
the whole suite.

The business-rule check uses the same narrowed command: each changed rule
(a threshold, boundary, check, default, error or effect) is put back to its
old version alone, and a rule whose old version still passes the tests is
reported as one no test notices. See
[Business rules that change silently](review-mode.md#business-rules-that-change-silently).

## Flaky tests

When one of the repository's test commands fails, the `test` step runs it
again, up to twice, with nothing changed. If a rerun passes, the command is
marked flaky: it does not block the merge request, and the report names it
so someone can fix or quarantine the test. When every run fails, the failing
test names are read from the runner's output (pytest, Go, Cargo, Maven,
Gradle, Jest, Vitest, PHPUnit, dotnet, RSpec, XCTest, Flutter). Tests that
failed in some runs but not others are flaky; a test that failed in every
run is a real failure and blocks, even when flaky tests fail beside it. A
failure that names no test is treated as real. Hidden acceptance tests and proofs already run several
times, and inconsistent results there mean the test is rejected, not that
the code is wrong.

## After a push: only what changed

When a merge request is checked again after a push, files whose content
(and base version) did not change since an earlier scan with the same
scanner configuration reuse that scan's findings; only the other files are
scanned again. The step output says how many scans were reused
(`reused_scans`). Secret scanning and dependency checks look at commits and
manifests and always run. The model review works the same way: each changed file's part of
the diff is hashed together with the spec, and only files whose hash
differs from the last review of the same branch go to the reviewers again.
Findings on the other files carry over with their proofs, which were
verified on exactly that code; the report says how many. When nothing
changed, no reviewer is called. The reviewers still get related code from
unchanged files as context. Turn it off with
`[policy.review] incremental = false`. `attestmr verify` re-runs proven
findings' proofs on a new head and drops the ones that now pass.
