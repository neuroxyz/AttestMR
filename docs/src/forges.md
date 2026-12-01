# Forges: GitHub and GitLab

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
