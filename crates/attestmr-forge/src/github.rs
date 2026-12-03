//! GitHub REST client (github.com and GitHub Enterprise Server), with token or
//! GitHub App authentication.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use async_trait::async_trait;
use serde_json::{json, Value};
use tokio::sync::Mutex;

use crate::{check, client, transport, Forge, ForgeComment, ForgeError, MrRef, NewMr, StatusState};

const API_VERSION: &str = "2026-03-10";
const NAME: &str = "github";

pub enum GithubAuth {
    Token(String),
    App {
        client_id: String,
        private_key_pem: String,
        installation_id: Option<u64>,
    },
}

pub struct GitHub {
    api: String,
    /// `owner/repo`.
    repo: String,
    auth: GithubAuth,
    http: reqwest::Client,
    /// Installation token and when it expires.
    cached: Mutex<Option<(String, SystemTime)>>,
}

impl GitHub {
    /// `api_base` is `https://api.github.com` or `https://HOST/api/v3`.
    pub fn new(api_base: Option<&str>, repo: &str, auth: GithubAuth) -> Result<Self, ForgeError> {
        if repo.split('/').count() != 2 || repo.split('/').any(str::is_empty) {
            return Err(ForgeError::Config(format!(
                "GitHub project must be owner/repo, got {repo:?}"
            )));
        }
        Ok(Self {
            api: api_base
                .unwrap_or("https://api.github.com")
                .trim_end_matches('/')
                .to_owned(),
            repo: repo.to_owned(),
            auth,
            http: client()?,
            cached: Mutex::new(None),
        })
    }

    fn app_jwt(client_id: &str, pem: &str) -> Result<String, ForgeError> {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        // iat 60 s in the past for clock drift; exp within GitHub's 10-minute limit.
        let claims = json!({ "iat": now.saturating_sub(60), "exp": now + 540, "iss": client_id });
        let key = jsonwebtoken::EncodingKey::from_rsa_pem(pem.as_bytes())
            .map_err(|e| ForgeError::Config(format!("GitHub App key: {e}")))?;
        jsonwebtoken::encode(
            &jsonwebtoken::Header::new(jsonwebtoken::Algorithm::RS256),
            &claims,
            &key,
        )
        .map_err(|e| ForgeError::Config(e.to_string()))
    }

    async fn token(&self) -> Result<String, ForgeError> {
        let (client_id, pem, installation) = match &self.auth {
            GithubAuth::Token(t) => return Ok(t.clone()),
            GithubAuth::App {
                client_id,
                private_key_pem,
                installation_id,
            } => (client_id, private_key_pem, *installation_id),
        };
        let mut cached = self.cached.lock().await;
        if let Some((tok, exp)) = cached.as_ref() {
            if *exp > SystemTime::now() + Duration::from_secs(300) {
                return Ok(tok.clone());
            }
        }
        let jwt = Self::app_jwt(client_id, pem)?;
        let id = match installation {
            Some(id) => id,
            None => {
                let v: Value = self
                    .send_with(
                        &jwt,
                        self.http
                            .get(format!("{}/repos/{}/installation", self.api, self.repo)),
                    )
                    .await?
                    .json()
                    .await
                    .map_err(transport(NAME))?;
                v["id"].as_u64().ok_or_else(|| {
                    ForgeError::Config("no GitHub App installation for this repository".into())
                })?
            }
        };
        let v: Value = self
            .send_with(
                &jwt,
                self.http
                    .post(format!("{}/app/installations/{id}/access_tokens", self.api)),
            )
            .await?
            .json()
            .await
            .map_err(transport(NAME))?;
        let token = v["token"]
            .as_str()
            .ok_or_else(|| ForgeError::Config("no installation token in response".into()))?
            .to_owned();
        // Installation tokens last one hour.
        *cached = Some((token.clone(), SystemTime::now() + Duration::from_secs(3300)));
        Ok(token)
    }

    async fn send_with(
        &self,
        bearer: &str,
        req: reqwest::RequestBuilder,
    ) -> Result<reqwest::Response, ForgeError> {
        let resp = req
            .header("Accept", "application/vnd.github+json")
            .header("X-GitHub-Api-Version", API_VERSION)
            .bearer_auth(bearer)
            .send()
            .await
            .map_err(transport(NAME))?;
        check(NAME, resp).await
    }

    async fn send(&self, req: reqwest::RequestBuilder) -> Result<reqwest::Response, ForgeError> {
        let token = self.token().await?;
        self.send_with(&token, req).await
    }

    fn url(&self, path: &str) -> String {
        format!("{}/repos/{}{path}", self.api, self.repo)
    }

    fn graphql_url(&self) -> String {
        // GHES serves GraphQL at /api/graphql next to /api/v3.
        match self.api.strip_suffix("/v3") {
            Some(base) => format!("{base}/graphql"),
            None => format!("{}/graphql", self.api),
        }
    }

    async fn head_sha(&self, mr: &MrRef) -> Result<String, ForgeError> {
        let v: Value = self
            .send(self.http.get(self.url(&format!("/pulls/{}", mr.number))))
            .await?
            .json()
            .await
            .map_err(transport(NAME))?;
        v.pointer("/head/sha")
            .and_then(Value::as_str)
            .map(String::from)
            .ok_or_else(|| ForgeError::Config("pull request has no head sha".into()))
    }

    fn web_host(&self) -> String {
        match self.api.as_str() {
            "https://api.github.com" => "https://github.com".to_owned(),
            other => other.trim_end_matches("/api/v3").to_owned(),
        }
    }
}

#[async_trait]
impl Forge for GitHub {
    fn name(&self) -> &'static str {
        NAME
    }

    async fn push_branch(&self, repo: &std::path::Path, branch: &str) -> Result<(), ForgeError> {
        let token = self.token().await?;
        let url = format!("{}/{}.git", self.web_host(), self.repo);
        // GitHub documents `x-access-token` as the username for installation tokens.
        crate::push::push(repo, &url, branch, "x-access-token", &token).await
    }

    async fn open_draft(&self, mr: &NewMr) -> Result<MrRef, ForgeError> {
        let body = json!({ "title": mr.title, "head": mr.head, "base": mr.base, "body": mr.body, "draft": true });
        let v: Value = self
            .send(self.http.post(self.url("/pulls")).json(&body))
            .await?
            .json()
            .await
            .map_err(transport(NAME))?;
        Ok(MrRef {
            number: v["number"].as_u64().unwrap_or(0),
            url: v["html_url"].as_str().unwrap_or("").to_owned(),
            node_id: v["node_id"].as_str().map(String::from),
        })
    }

    async fn update_description(&self, mr: &MrRef, body: &str) -> Result<(), ForgeError> {
        self.send(
            self.http
                .patch(self.url(&format!("/pulls/{}", mr.number)))
                .json(&json!({ "body": body })),
        )
        .await?;
        Ok(())
    }

    async fn mark_ready(&self, mr: &MrRef, _title: &str) -> Result<(), ForgeError> {
        let id = mr
            .node_id
            .clone()
            .ok_or_else(|| ForgeError::Config("pull request node id unknown".into()))?;
        let query = "mutation($id: ID!) { markPullRequestReadyForReview(input: {pullRequestId: $id}) { pullRequest { isDraft } } }";
        let v: Value = self
            .send(
                self.http
                    .post(self.graphql_url())
                    .json(&json!({ "query": query, "variables": { "id": id } })),
            )
            .await?
            .json()
            .await
            .map_err(transport(NAME))?;
        if let Some(errors) = v.get("errors") {
            return Err(ForgeError::Http {
                forge: NAME,
                status: 200,
                message: errors.to_string().chars().take(500).collect(),
            });
        }
        Ok(())
    }

    async fn comment(&self, mr: &MrRef, body: &str) -> Result<u64, ForgeError> {
        let v: Value = self
            .send(
                self.http
                    .post(self.url(&format!("/issues/{}/comments", mr.number)))
                    .json(&json!({ "body": body })),
            )
            .await?
            .json()
            .await
            .map_err(transport(NAME))?;
        Ok(v["id"].as_u64().unwrap_or(0))
    }

    async fn fetch_change(
        &self,
        repo: &std::path::Path,
        mr: &MrRef,
    ) -> Result<crate::MrInfo, ForgeError> {
        let v: Value = self
            .send(self.http.get(self.url(&format!("/pulls/{}", mr.number))))
            .await?
            .json()
            .await
            .map_err(transport(NAME))?;
        let info = crate::MrInfo {
            title: v["title"].as_str().unwrap_or("").to_owned(),
            description: v["body"].as_str().unwrap_or("").to_owned(),
            head_sha: v
                .pointer("/head/sha")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned(),
            base_ref: v
                .pointer("/base/ref")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned(),
            draft: v["draft"] == true,
            author: v
                .pointer("/user/login")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned(),
        };
        if info.base_ref.is_empty() {
            return Err(ForgeError::Config(format!(
                "pull request {} not found",
                mr.number
            )));
        }
        let token = self.token().await?;
        let url = format!("{}/{}.git", self.web_host(), self.repo);
        // `refs/pull/N/head` is on the base repository, fork or not.
        let refspecs = crate::push::change_refspecs(
            mr.number,
            &format!("refs/pull/{}/head", mr.number),
            &info.base_ref,
        );
        crate::push::fetch(repo, &url, &refspecs, "x-access-token", &token).await?;
        Ok(info)
    }

    async fn update_comment(&self, _mr: &MrRef, id: u64, body: &str) -> Result<(), ForgeError> {
        self.send(
            self.http
                .patch(self.url(&format!("/issues/comments/{id}")))
                .json(&json!({ "body": body })),
        )
        .await?;
        Ok(())
    }

    async fn inline_comment(
        &self,
        mr: &MrRef,
        path: &str,
        line: u32,
        body: &str,
    ) -> Result<u64, ForgeError> {
        let sha = self.head_sha(mr).await?;
        let payload =
            json!({ "body": body, "commit_id": sha, "path": path, "line": line, "side": "RIGHT" });
        let v: Value = self
            .send(
                self.http
                    .post(self.url(&format!("/pulls/{}/comments", mr.number)))
                    .json(&payload),
            )
            .await?
            .json()
            .await
            .map_err(transport(NAME))?;
        Ok(v["id"].as_u64().unwrap_or(0))
    }

    async fn add_labels(&self, mr: &MrRef, labels: &[String]) -> Result<(), ForgeError> {
        self.send(
            self.http
                .post(self.url(&format!("/issues/{}/labels", mr.number)))
                .json(&json!({ "labels": labels })),
        )
        .await?;
        Ok(())
    }

    async fn set_status(
        &self,
        sha: &str,
        state: StatusState,
        context: &str,
        description: &str,
        url: Option<&str>,
    ) -> Result<(), ForgeError> {
        // Check runs carry a summary and show in the checks tab, but only GitHub
        // Apps may create them; token auth falls back to a commit status.
        if matches!(self.auth, GithubAuth::App { .. }) {
            let (status, conclusion) = match state {
                StatusState::Pending => ("in_progress", None),
                StatusState::Success => ("completed", Some("success")),
                StatusState::Failure => ("completed", Some("failure")),
            };
            let mut body = json!({
                "name": context,
                "head_sha": sha,
                "status": status,
                "output": { "title": description.chars().take(200).collect::<String>(), "summary": description },
            });
            if let Some(c) = conclusion {
                body["conclusion"] = json!(c);
            }
            if let Some(u) = url {
                body["details_url"] = json!(u);
            }
            self.send(self.http.post(self.url("/check-runs")).json(&body))
                .await?;
            return Ok(());
        }
        let state = match state {
            StatusState::Pending => "pending",
            StatusState::Success => "success",
            StatusState::Failure => "failure",
        };
        let mut body = json!({ "state": state, "context": context, "description": description.chars().take(140).collect::<String>() });
        if let Some(u) = url {
            body["target_url"] = json!(u);
        }
        self.send(
            self.http
                .post(self.url(&format!("/statuses/{sha}")))
                .json(&body),
        )
        .await?;
        Ok(())
    }

    async fn request_reviewers(&self, mr: &MrRef, users: &[String]) -> Result<(), ForgeError> {
        // `@org/team` entries are teams; plain names (with or without @) are users.
        let (teams, people): (Vec<&String>, Vec<&String>) =
            users.iter().partition(|u| u.contains('/'));
        let reviewers: Vec<&str> = people.iter().map(|u| u.trim_start_matches('@')).collect();
        let team_reviewers: Vec<&str> = teams.iter().filter_map(|t| t.rsplit('/').next()).collect();
        if reviewers.is_empty() && team_reviewers.is_empty() {
            return Ok(());
        }
        let body = json!({ "reviewers": reviewers, "team_reviewers": team_reviewers });
        self.send(
            self.http
                .post(self.url(&format!("/pulls/{}/requested_reviewers", mr.number)))
                .json(&body),
        )
        .await?;
        Ok(())
    }

    async fn comments(&self, mr: &MrRef) -> Result<Vec<ForgeComment>, ForgeError> {
        let mut out = Vec::new();
        for page in 1..=20 {
            let v: Value = self
                .send(self.http.get(self.url(&format!(
                    "/issues/{}/comments?per_page=100&page={page}",
                    mr.number
                ))))
                .await?
                .json()
                .await
                .map_err(transport(NAME))?;
            let items = v.as_array().cloned().unwrap_or_default();
            let n = items.len();
            out.extend(items.into_iter().map(|c| {
                ForgeComment {
                    id: c["id"].as_u64().unwrap_or(0),
                    author: c
                        .pointer("/user/login")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_owned(),
                    body: c["body"].as_str().unwrap_or("").to_owned(),
                }
            }));
            if n < 100 {
                break;
            }
        }
        Ok(out)
    }

    async fn thumbs_down(&self, _mr: &MrRef, comment_id: u64) -> Result<Vec<String>, ForgeError> {
        let v: Value = self
            .send(self.http.get(self.url(&format!(
                "/issues/comments/{comment_id}/reactions?content=-1&per_page=100"
            ))))
            .await?
            .json()
            .await
            .map_err(transport(NAME))?;
        Ok(v.as_array()
            .into_iter()
            .flatten()
            .filter_map(|r| {
                r.pointer("/user/login")
                    .and_then(Value::as_str)
                    .map(String::from)
            })
            .collect())
    }

    async fn read_file(&self, path: &str, git_ref: &str) -> Result<Option<String>, ForgeError> {
        let token = self.token().await?;
        let resp = self
            .http
            .get(self.url(&format!("/contents/{path}?ref={git_ref}")))
            .header("Accept", "application/vnd.github.raw+json")
            .header("X-GitHub-Api-Version", API_VERSION)
            .bearer_auth(token)
            .send()
            .await
            .map_err(transport(NAME))?;
        if resp.status().as_u16() == 404 {
            return Ok(None);
        }
        Ok(Some(
            check(NAME, resp)
                .await?
                .text()
                .await
                .map_err(transport(NAME))?,
        ))
    }

    async fn thread_resolution(&self, mr: &MrRef) -> Result<Vec<(u64, bool)>, ForgeError> {
        // Thread resolution is only exposed through GraphQL.
        let (owner, name) = self.repo.split_once('/').unwrap_or((&self.repo, ""));
        let query = "query($owner: String!, $name: String!, $number: Int!) { repository(owner: $owner, name: $name) { pullRequest(number: $number) { reviewThreads(first: 100) { nodes { isResolved comments(first: 1) { nodes { databaseId } } } } } } }";
        let v: Value = self
            .send(self.http.post(self.graphql_url()).json(&json!({ "query": query, "variables": { "owner": owner, "name": name, "number": mr.number } })))
            .await?
            .json()
            .await
            .map_err(transport(NAME))?;
        if let Some(errors) = v.get("errors") {
            return Err(ForgeError::Http {
                forge: NAME,
                status: 200,
                message: errors.to_string().chars().take(500).collect(),
            });
        }
        Ok(
            v.pointer("/data/repository/pullRequest/reviewThreads/nodes")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(|t| {
                    Some((
                        t.pointer("/comments/nodes/0/databaseId")?.as_u64()?,
                        t["isResolved"].as_bool()?,
                    ))
                })
                .collect(),
        )
    }
}
