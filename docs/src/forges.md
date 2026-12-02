# Forges: GitHub, GitLab, Bitbucket and Azure DevOps

AttestMR pushes its work branch, opens a **draft** merge request, posts the
report and inline comments, and sets a commit status. It never merges. The
clients have no merge operation, and a test checks that no merge endpoint
appears in their code.

## GitHub (github.com or Enterprise Server)

```toml
[forge]
kind = "github"
project = "acme/shop"
token_env = "GITHUB_TOKEN"          # or a GitHub App, below
# base_url = "https://github.example.com/api/v3"   # Enterprise Server
webhook_secret_env = "ATTESTMR_WEBHOOK_SECRET"
bot_username = "attestmr[bot]"
```

A fine-grained token or the Actions token needs these permissions:
- contents: write;
- pull requests: write;
- issues: write;
- commit statuses: write.

A **GitHub App** is better for teams:

```toml
[forge.github_app]
client_id = "Iv1.0123456789abcdef"
private_key_env = "ATTESTMR_GITHUB_APP_KEY"   # the PEM, from a secret
# installation_id = 12345                       # looked up when omitted
```

Installation tokens are fetched and cached until shortly before they
expire.

With a GitHub App, the result is a **check run** with a summary. With a
token, it is a commit status, because only Apps can create check runs.

If the checkout has no `CODEOWNERS` and the risk route asks for code
owners, the file is read from the forge at the base branch.

## GitLab (gitlab.com or self-managed)

```toml
[forge]
kind = "gitlab"
project = "group/subgroup/shop"
token_env = "ATTESTMR_GITLAB_TOKEN"   # project or group access token, api scope
base_url = "https://gitlab.example.com/api/v4"
webhook_secret_env = "ATTESTMR_WEBHOOK_SECRET"
bot_username = "project_123_bot_abc"
```

How GitLab features map:
- **Draft and ready.** Drafts use a `Draft:` title prefix, which is removed
  when the merge request becomes ready.
- **Inline comments.** These are diff discussions.
- **Status.** Shown as an external commit status.
- **Approvers.** Requested as reviewers. On Premium and Ultimate,
  AttestMR also adds an approval rule.

## Bitbucket Cloud

```toml
[forge]
kind = "bitbucket"
project = "acme/shop"                 # workspace/repository
token_env = "BITBUCKET_TOKEN"
```

Use a repository, project or workspace access token with the scopes
"Repositories: write" and "Pull requests: write". Bitbucket has no labels and
no comment reactions, so labels are skipped and verdicts come from resolved
comment threads and `/attestmr` commands. List approvers as Atlassian account
ids or `{uuid}`s; Bitbucket Cloud no longer looks up usernames.

## Azure DevOps

```toml
[forge]
kind = "azure_devops"
project = "acme/Shop/shop"            # organization/project/repository
token_env = "AZURE_DEVOPS_PAT"
# base_url = "https://ado.example.com/tfs"   # Azure DevOps Server collection URL
```

The personal access token needs "Code: read & write" and "Code: status".
Pull request descriptions are cut to Azure's 4000-character limit with a
pointer to `attestmr report`. Each comment is a thread; a thread marked
fixed, won't fix, closed or by design counts as resolved. Azure has no
thumbs-down reaction. Approvers are identity GUIDs, or names and emails that
are looked up on dev.azure.com (not on Azure DevOps Server).

AttestMR never completes a pull request or sets auto-complete; a test checks
the client code for both.

### Webhooks

`attestmr serve` takes webhooks from GitHub and GitLab only. On Bitbucket
and Azure DevOps, run the commands from a pipeline instead (`attestmr run
resume`, `attestmr verify`, `attestmr learn sync`).
