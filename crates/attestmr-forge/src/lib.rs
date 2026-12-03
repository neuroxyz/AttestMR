//! GitHub, GitLab, Bitbucket Cloud and Azure DevOps clients.
//!
//! AttestMR never merges: no client here has a merge operation, and a test
//! scans the sources for merge endpoints. Humans merge.

pub mod attest;
pub mod azure;
pub mod bitbucket;
pub mod github;
pub mod gitlab;
pub mod policy_rules;
pub mod push;
pub mod report;
pub mod step;

use async_trait::async_trait;
use serde::{Deserialize, Serialize};

#[derive(Debug, thiserror::Error)]
pub enum ForgeError {
    #[error("{forge}: HTTP {status}: {message}")]
    Http {
        forge: &'static str,
        status: u16,
        message: String,
    },
    #[error("{forge}: request failed: {message}")]
    Transport {
        forge: &'static str,
        message: String,
    },
    #[error("{0}")]
    Config(String),
    #[error("git push failed: {0}")]
    Push(String),
    #[error("git fetch failed: {0}")]
    Fetch(String),
}

/// A merge request someone else opened, as review mode needs it. Its head
/// and base commits have been fetched to `change_refs(number)`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MrInfo {
    pub title: String,
    pub description: String,
    pub head_sha: String,
    pub base_ref: String,
    pub draft: bool,
    /// Who opened it, as the forge's comment events name people.
    #[serde(default)]
    pub author: String,
}

/// Where `fetch_change` puts a merge request's head and base, in a repository
/// that may hold nothing else (the webhook server's checkout).
pub fn change_refs(number: u64) -> (String, String) {
    (
        format!("refs/attestmr/mr-{number}/head"),
        format!("refs/attestmr/mr-{number}/base"),
    )
}

/// A merge request (GitLab) or pull request (GitHub).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MrRef {
    /// PR number or MR iid.
    pub number: u64,
    pub url: String,
    /// GitHub GraphQL node id, needed to mark a PR ready.
    pub node_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ForgeComment {
    pub id: u64,
    pub author: String,
    pub body: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StatusState {
    Pending,
    Success,
    Failure,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NewMr {
    pub head: String,
    pub base: String,
    pub title: String,
    pub body: String,
}

/// What AttestMR may do on a forge. There is deliberately no merge.
#[async_trait]
pub trait Forge: Send + Sync {
    fn name(&self) -> &'static str;
    /// Pushes `branch` from the local repository.
    async fn push_branch(&self, repo: &std::path::Path, branch: &str) -> Result<(), ForgeError>;
    async fn open_draft(&self, mr: &NewMr) -> Result<MrRef, ForgeError>;
    async fn update_description(&self, mr: &MrRef, body: &str) -> Result<(), ForgeError>;
    /// Moves a draft to ready for review; `title` is the undrafted title.
    async fn mark_ready(&self, mr: &MrRef, title: &str) -> Result<(), ForgeError>;
    async fn comment(&self, mr: &MrRef, body: &str) -> Result<u64, ForgeError>;
    /// Replaces the text of a general comment AttestMR posted, so a review
    /// stays one comment however often the merge request is pushed.
    async fn update_comment(&self, mr: &MrRef, id: u64, body: &str) -> Result<(), ForgeError>;
    /// Reads a merge request and fetches its head and base into `repo`
    /// (see `change_refs`), including a head that lives in a fork.
    async fn fetch_change(&self, repo: &std::path::Path, mr: &MrRef) -> Result<MrInfo, ForgeError>;
    /// A comment on a line of the head version of `path`.
    async fn inline_comment(
        &self,
        mr: &MrRef,
        path: &str,
        line: u32,
        body: &str,
    ) -> Result<u64, ForgeError>;
    async fn add_labels(&self, mr: &MrRef, labels: &[String]) -> Result<(), ForgeError>;
    async fn set_status(
        &self,
        sha: &str,
        state: StatusState,
        context: &str,
        description: &str,
        url: Option<&str>,
    ) -> Result<(), ForgeError>;
    /// Requests review from users (and on GitLab adds an approval rule where available).
    async fn request_reviewers(&self, mr: &MrRef, users: &[String]) -> Result<(), ForgeError>;
    async fn comments(&self, mr: &MrRef) -> Result<Vec<ForgeComment>, ForgeError>;
    /// Usernames that reacted to a comment with thumbs-down.
    async fn thumbs_down(&self, mr: &MrRef, comment_id: u64) -> Result<Vec<String>, ForgeError>;
    async fn read_file(&self, path: &str, git_ref: &str) -> Result<Option<String>, ForgeError>;
    /// Whether each inline comment's thread is resolved, by the comment's id.
    /// Comments outside resolvable threads are left out.
    async fn thread_resolution(&self, _mr: &MrRef) -> Result<Vec<(u64, bool)>, ForgeError> {
        Ok(Vec::new())
    }
}

pub(crate) fn client() -> Result<reqwest::Client, ForgeError> {
    attestmr_core::privacy::guard_client(reqwest::Client::builder())
        .user_agent(concat!("attestmr/", env!("CARGO_PKG_VERSION")))
        .timeout(std::time::Duration::from_secs(30))
        .build()
        .map_err(|e| ForgeError::Config(e.to_string()))
}

/// Error bodies are cut short: they can echo request content.
pub(crate) async fn check(
    forge: &'static str,
    resp: reqwest::Response,
) -> Result<reqwest::Response, ForgeError> {
    if resp.status().is_success() {
        return Ok(resp);
    }
    let status = resp.status().as_u16();
    let message = resp
        .text()
        .await
        .unwrap_or_default()
        .chars()
        .take(500)
        .collect();
    Err(ForgeError::Http {
        forge,
        status,
        message,
    })
}

pub(crate) fn transport(forge: &'static str) -> impl Fn(reqwest::Error) -> ForgeError {
    move |e| ForgeError::Transport {
        forge,
        message: e.without_url().to_string(),
    }
}

/// Builds the configured forge client. Tokens come from the environment and
/// are registered with the redactor so they never reach logs or reports.
pub fn from_config(
    cfg: &attestmr_core::config::ForgeConfig,
    redactor: &attestmr_core::Redactor,
) -> Result<std::sync::Arc<dyn Forge>, ForgeError> {
    let env = |name: &str| -> Result<String, ForgeError> {
        let v = std::env::var(name)
            .map_err(|_| ForgeError::Config(format!("environment variable {name} is not set")))?;
        redactor.register(v.clone());
        Ok(v)
    };
    match cfg.kind {
        attestmr_core::config::ForgeKind::Github => {
            let auth = match (&cfg.github_app, &cfg.token_env) {
                (Some(app), _) => github::GithubAuth::App {
                    client_id: app.client_id.clone(),
                    private_key_pem: env(&app.private_key_env)?,
                    installation_id: app.installation_id,
                },
                (None, Some(t)) => github::GithubAuth::Token(env(t)?),
                (None, None) => {
                    return Err(ForgeError::Config(
                        "[forge] needs token_env or github_app".into(),
                    ))
                }
            };
            Ok(std::sync::Arc::new(github::GitHub::new(
                cfg.base_url.as_deref(),
                &cfg.project,
                auth,
            )?))
        }
        attestmr_core::config::ForgeKind::Gitlab => {
            let t = cfg
                .token_env
                .as_deref()
                .ok_or_else(|| ForgeError::Config("[forge] needs token_env for GitLab".into()))?;
            Ok(std::sync::Arc::new(gitlab::GitLab::new(
                cfg.base_url.as_deref(),
                &cfg.project,
                env(t)?,
            )?))
        }
        attestmr_core::config::ForgeKind::Bitbucket => {
            let t = cfg.token_env.as_deref().ok_or_else(|| {
                ForgeError::Config("[forge] needs token_env for Bitbucket".into())
            })?;
            Ok(std::sync::Arc::new(bitbucket::Bitbucket::new(
                cfg.base_url.as_deref(),
                &cfg.project,
                env(t)?,
            )?))
        }
        attestmr_core::config::ForgeKind::AzureDevops => {
            let t = cfg.token_env.as_deref().ok_or_else(|| {
                ForgeError::Config("[forge] needs token_env for Azure DevOps".into())
            })?;
            Ok(std::sync::Arc::new(azure::AzureDevOps::new(
                cfg.base_url.as_deref(),
                &cfg.project,
                env(t)?,
            )?))
        }
    }
}
