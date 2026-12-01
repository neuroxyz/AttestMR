# Running ProofGate from CI

ProofGate runs on a merge request when someone adds the `proofgate` label or
writes a `/proofgate` command in a comment:

| Command | Who | Effect |
|---|---|---|
| `/proofgate run` | spec or required approvers | start a run (from `documents`) or continue it |
| `/proofgate approve` | spec approvers | approve and freeze the spec |
| `/proofgate answer REQ-004 <text>` | spec approvers | answer an open question |
| `/proofgate dismiss <id> <reason>` | spec or required approvers | dismiss a finding; the report is regenerated |

Approvers come from `[policy] spec_approvers` and `required_approvers` in
`proofgate.toml`. Commands only count at the start of a line and outside code
blocks, and comments by `[forge] bot_username` are never commands.

ProofGate never merges. It opens a draft, keeps it a draft while anything
blocks, and marks it ready for human review otherwise.

## GitHub Actions

```yaml
# .github/workflows/proofgate.yml
name: ProofGate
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
  proofgate:
    if: >-
      (github.event_name == 'pull_request' && github.event.label.name == 'proofgate') ||
      (github.event.issue.pull_request && contains(github.event.comment.body, '/proofgate'))
    runs-on: ubuntu-latest
    concurrency: proofgate-${{ github.event.issue.number || github.event.pull_request.number }}
    env:
      GITHUB_TOKEN: ${{ secrets.GITHUB_TOKEN }}
      PROOFGATE_SEAL_KEY: ${{ secrets.PROOFGATE_SEAL_KEY }}
      ANTHROPIC_API_KEY: ${{ secrets.ANTHROPIC_API_KEY }}
      OPENAI_API_KEY: ${{ secrets.OPENAI_API_KEY }}
    steps:
      - uses: actions/checkout@v4
        with:
          fetch-depth: 0
      - uses: OWNER/proofgate@v0
        with:
          documents: docs/requirements/orders.md
```

With `[forge] kind = "github"` and `token_env = "GITHUB_TOKEN"` in
`proofgate.toml`. A GitHub App (`[forge.github_app]`) can be used instead of
the workflow token; its installation tokens are fetched and cached by
ProofGate.

Run state (spec, sealed hidden tests, event log) is carried between jobs of
the same pull request with the Actions cache. Hidden tests in it are
encrypted with `PROOFGATE_SEAL_KEY`.

## GitLab CI

```yaml
# .gitlab-ci.yml
include:
  - component: $CI_SERVER_FQDN/OWNER/proofgate/proofgate@0
    inputs:
      download_url: https://github.com/OWNER/proofgate/releases
      documents: docs/requirements/orders.md
```

The job runs on merge request pipelines when the merge request has the
`proofgate` label. Set `PROOFGATE_SEAL_KEY`, provider keys and the forge token
(`[forge] token_env`, a project or group access token) as masked CI/CD
variables.

GitLab does not start pipelines for comments. Either run `proofgate serve`
(below), or start a pipeline with a trigger token and pass the comment:

```sh
curl -X POST --fail \
  --form token="$TRIGGER_TOKEN" --form ref=main \
  --form "variables[PROOFGATE_MR_IID]=42" \
  --form "variables[PROOFGATE_COMMENT]=/proofgate approve" \
  --form "variables[PROOFGATE_COMMENT_AUTHOR]=alice" \
  "https://gitlab.example.com/api/v4/projects/123/trigger/pipeline"
```

Trigger variables are only a claim, so ProofGate looks the comment up on the
merge request through the API and acts only if a note with that text by that
author exists.

## Webhook server

`proofgate serve --listen 0.0.0.0:8080` receives webhooks from either forge
at `/webhooks/github` or `/webhooks/gitlab`:

- GitHub deliveries must carry a valid `X-Hub-Signature-256`; GitLab
  deliveries a matching `X-Gitlab-Token`. Set the secret in the environment
  variable named by `[forge] webhook_secret_env`; without it, webhooks are
  refused.
- Each delivery is handled once (`X-GitHub-Delivery`, GitLab `webhook-id`);
  if handling fails, the forge's retry is processed.
- `/healthz` and `/metrics` (Prometheus text) need no authentication.
- `/api/runs`, `/api/runs/{id}`, `/api/runs/{id}/events` and
  `/api/runs/{id}/report` serve the editor extension and need
  `Authorization: Bearer $PROOFGATE_API_TOKEN`; without that variable the API
  is off.

The server has no checkout, so it applies commands to existing runs and
regenerates reports, but does not start runs; start those from CI.
