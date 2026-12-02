# Running AttestMR from CI

AttestMR runs on a merge request when someone adds the `attestmr` label or
writes a `/attestmr` command in a comment:

| Command | Who | Effect |
|---|---|---|
| `/attestmr run` | spec or required approvers | start a run (from `documents`) or continue it |
| `/attestmr approve` | spec approvers | approve and freeze the spec |
| `/attestmr answer REQ-004 <text>` | spec approvers | answer an open question |
| `/attestmr dismiss <id> <reason>` | spec or required approvers | dismiss a finding; the report is regenerated |

Approvers come from `[policy] spec_approvers` and `required_approvers` in
`attestmr.toml`. Commands only count at the start of a line and outside code
blocks, and comments by `[forge] bot_username` are never commands.

AttestMR never merges. It opens a draft, keeps it a draft while anything
blocks, and marks it ready for human review otherwise.

## GitHub Actions

```yaml
# .github/workflows/attestmr.yml
name: AttestMR
on:
  pull_request:
    types: [labeled]
  issue_comment:
    types: [created]

permissions:
  contents: write
  pull-requests: write
  issues: write
  statuses: write

jobs:
  attestmr:
    if: >-
      (github.event_name == 'pull_request' && github.event.label.name == 'attestmr') ||
      (github.event.issue.pull_request && contains(github.event.comment.body, '/attestmr'))
    runs-on: ubuntu-latest
    concurrency: attestmr-${{ github.event.issue.number || github.event.pull_request.number }}
    env:
      GITHUB_TOKEN: ${{ secrets.GITHUB_TOKEN }}
      ATTESTMR_SEAL_KEY: ${{ secrets.ATTESTMR_SEAL_KEY }}
      ANTHROPIC_API_KEY: ${{ secrets.ANTHROPIC_API_KEY }}
      OPENAI_API_KEY: ${{ secrets.OPENAI_API_KEY }}
    steps:
      - uses: actions/checkout@v4
        with:
          fetch-depth: 0
      - uses: neuroxyz/AttestMR@v0
        with:
          documents: docs/requirements/orders.md
```

With `[forge] kind = "github"` and `token_env = "GITHUB_TOKEN"` in
`attestmr.toml`. A GitHub App (`[forge.github_app]`) can be used instead of
the workflow token; its installation tokens are fetched and cached by
AttestMR.

Run state (spec, sealed hidden tests, event log) is carried between jobs of
the same pull request with the Actions cache. Hidden tests in it are
encrypted with `ATTESTMR_SEAL_KEY`.

### Replaying proofs on every push

A proven finding stays blocking until its proof passes. When someone pushes
a fix to the branch, `attestmr verify` re-runs the proofs on the new head,
updates the report, and fails while any defect is still there:

```yaml
on:
  pull_request:
    types: [synchronize]
jobs:
  attestmr-verify:
    if: startsWith(github.head_ref, 'attestmr/')
    runs-on: ubuntu-latest
    steps:
      - uses: actions/checkout@v4
        with: { fetch-depth: 0 }
      - uses: neuroxyz/AttestMR@v0
        with:
          command: verify
```

## GitLab CI

```yaml
# .gitlab-ci.yml
include:
  - component: $CI_SERVER_FQDN/<group>/attestmr/attestmr@0   # the GitLab project that hosts the component
    inputs:
      download_url: https://github.com/neuroxyz/AttestMR/releases
      documents: docs/requirements/orders.md
```

The job runs on merge request pipelines when the merge request has the
`attestmr` label. Set `ATTESTMR_SEAL_KEY`, provider keys and the forge token
(`[forge] token_env`, a project or group access token) as masked CI/CD
variables.

GitLab does not start pipelines for comments. Either run `attestmr serve`
(below), or start a pipeline with a trigger token and pass the comment:

```sh
curl -X POST --fail \
  --form token="$TRIGGER_TOKEN" --form ref=main \
  --form "variables[ATTESTMR_MR_IID]=42" \
  --form "variables[ATTESTMR_COMMENT]=/attestmr approve" \
  --form "variables[ATTESTMR_COMMENT_AUTHOR]=alice" \
  "https://gitlab.example.com/api/v4/projects/123/trigger/pipeline"
```

Trigger variables are only a claim, so AttestMR looks the comment up on the
merge request through the API and acts only if a note with that text by that
author exists.

## Webhook server

`attestmr serve --listen 0.0.0.0:8080` receives webhooks from either forge
at `/webhooks/github` or `/webhooks/gitlab`:

- GitHub deliveries must carry a valid `X-Hub-Signature-256`; GitLab
  deliveries a matching `X-Gitlab-Token`. Set the secret in the environment
  variable named by `[forge] webhook_secret_env`; without it, webhooks are
  refused.
- Each delivery is handled once (`X-GitHub-Delivery`, GitLab `webhook-id`);
  if handling fails, the forge's retry is processed.
- Approvals and merges trigger publishing of the acceptance suite, when
  enabled. Closing an MR, and an hourly timer, update the review verdicts.
- `/healthz` and `/metrics` (Prometheus text) need no authentication.
- `/api/runs`, `/api/runs/{id}`, `/api/runs/{id}/events` and
  `/api/runs/{id}/report` serve the editor extension and need
  `Authorization: Bearer $ATTESTMR_API_TOKEN`; without that variable the API
  is off.

The server has no checkout, so it applies commands to existing runs and
regenerates reports, but does not start runs; start those from CI.

### Team page

With `ATTESTMR_API_TOKEN` set, `attestmr serve` also serves a read-only page
at `/` for the team: recent runs, and for each run its report, steps, spec
and event log.

![The team page showing a blocked run](assets/team-page.jpg)

The page asks for the API token and keeps it in that browser tab only. It
runs under a Content-Security-Policy that allows only its own script and the
API, and it puts report text, which can contain model output, into the page
as text, never as HTML. Put the server behind TLS when it is reachable from
other machines.
