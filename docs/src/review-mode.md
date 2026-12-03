# Using AttestMR as a reviewer

AttestMR does not have to write the code. `attestmr review` checks a change
someone else wrote, whether a colleague, Copilot, Cursor or any other agent,
and reports what it can prove.

```sh
attestmr review --base main --head feature/order-totals \
  --title "Order totals" --description-file pr-body.md
```

It runs, in the sandbox:

- the repository's own build, tests and changed-line coverage;
- the [cheating detector](cheating.md) (deleted, skipped or weakened tests);
- security scanners and checks of new dependencies;
- the risk score, with the [static leads](#where-model-reviews-go-wrong)
  that reviews often miss;
- mutation testing, when enabled;
- migration, refactor and API-break proofs;
- the blind review by two models, where only a finding with a failing test
  blocks.

It does not write or change code, push, open a merge request, or merge. The
branch is pinned to its commit when the review starts. Configuration and
services come from the base branch, so a merge request cannot weaken its
own review.

## The spec in review mode

There is no approved document, so the merge request's title and description
stand in for the spec: the reviewers check the change against what it says
it does. The report says so at the top. Hidden acceptance tests are not
written in review mode; they need a spec someone approved (see
[Getting started](getting-started.md)).

## Posting on the merge request

With a `[forge]` section and `--mr <number>`, the review goes onto that
merge request:

- the report as one comment;
- each proven finding as an inline comment on its line;
- a commit status (`attestmr`), failing when something is proven.

The description, draft state, labels and reviewers stay as their author set
them. `/attestmr dismiss <id> <reason>` works on these comments as on any
run. Without `--mr`, the report is printed. `--check` makes the command fail
when something blocks, for CI.

## In CI

GitHub Actions, on every pull request:

```yaml
on: pull_request
permissions:
  contents: read
  pull-requests: write
  statuses: write
jobs:
  attestmr-review:
    runs-on: ubuntu-latest
    steps:
      - uses: actions/checkout@v4
        with:
          fetch-depth: 0
      - run: curl --proto '=https' --tlsv1.2 -LsSf https://github.com/neuroxyz/AttestMR/releases/latest/download/attestmr-cli-installer.sh | sh
      - name: Review
        env:
          GITHUB_TOKEN: ${{ secrets.GITHUB_TOKEN }}
          OPENAI_API_KEY: ${{ secrets.OPENAI_API_KEY }}
          GEMINI_API_KEY: ${{ secrets.GEMINI_API_KEY }}
          # Through the environment, never pasted into the script: a title
          # or description is text anyone opening a pull request controls.
          PR_TITLE: ${{ github.event.pull_request.title }}
          PR_BODY: ${{ github.event.pull_request.body }}
          PR_NUMBER: ${{ github.event.pull_request.number }}
          BASE_REF: ${{ github.base_ref }}
        run: |
          printf '%s' "$PR_BODY" > "$RUNNER_TEMP/pr-body.md"
          attestmr review --base "origin/$BASE_REF" --head HEAD \
            --title "$PR_TITLE" --description-file "$RUNNER_TEMP/pr-body.md" \
            --mr "$PR_NUMBER"
```

GitLab CI works the same way with `CI_MERGE_REQUEST_TITLE`,
`CI_MERGE_REQUEST_DESCRIPTION`, `CI_MERGE_REQUEST_IID` and
`CI_MERGE_REQUEST_TARGET_BRANCH_NAME`. A base that exists only as a remote
branch or a commit is fine: review mode points a temporary local branch at
it, and at the head, and deletes both afterwards.

## Where model reviews go wrong

Model reviewers are useful, and they fail in two familiar ways.

**Useless comments.** Style and naming opinions, speculative "consider
handling errors", restating the diff. AttestMR's answers:

- A comment blocks only with a proof: a test that fails on the branch,
  three times out of three, and passes on the base for a regression.
- An unproven claim is posted only if both reviewers, from different model
  families, raised it independently, and then only as a question.
- Reviewers are told not to report style, naming or speculation, and that
  an empty list is a valid answer.
- [Learning](learning.md) mutes categories whose comments people keep
  dismissing, for unproven questions only.

**Missed problems.** Reviews see a diff, not the system, and miss what
needs context:

| What gets missed | What AttestMR adds |
|---|---|
| **N+1 queries and DB-heavy code**: a query, lazy load or HTTP call per loop iteration, which is fast in tests and slow in production | A static scan of the changed lines for database and remote calls inside loops (Django, SQLAlchemy, Spring Data, JPA, JDBC, Prisma, TypeORM, Sequelize, Mongoose, ActiveRecord, Eloquent, Entity Framework, GORM, sqlx and plain drivers), and for related records read lazily in a Django or Rails loop. Each is handed to the reviewers to prove with a test that counts queries. |
| **Broken existing features**: a function removed or renamed while other code still calls it, or a caller relying on old behaviour | A scan for removed functions still called anywhere in the repository; the existing breaking-API check; call sites of every changed function in the reviewers' context; the repository's own tests; refactor proofs that call old and new code with the same inputs. |
| **Ignoring the codebase's structure**: logic in the wrong layer, a helper reimplemented | A map of the repository's folders and the neighbours of each changed file, given to the reviewers, and a scan for new functions named like one that already exists elsewhere. |
| **Slow code generally** | Performance proofs time changed functions on both versions and report slowdowns of 20% or more at p < 0.01. |

The scans are leads, listed in the report under "Often missed in review".
They block nothing on their own; a reviewer's proof does.

## Limits

- The scans read text, not types. Database calls are recognised by the
  usual names of clients, repositories and ORM methods; a query behind a
  helper with an unusual name is missed, and a call that only looks like a
  query is listed. Only loops and calls on changed lines are reported.
- Lazy loading is recognised for Django and Rails only. In Hibernate, it
  depends on mappings the scan does not read; reviewers are asked to look
  for it.
- Broken callers are found for removed or renamed functions. A changed
  signature, default or behaviour is left to compilers, the tests, the
  breaking-API check and the reviewers.
- Duplicate helpers are matched by name, not by what they do.
- Proof-based review only blocks on what a model can write a failing test
  for. A problem no reviewer notices is not reported. Review mode makes a
  human reviewer's job shorter, not unnecessary.
