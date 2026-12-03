//! Bitbucket Cloud REST 2.0 client, with repository, project or workspace
//! access tokens.
//!
//! Bitbucket has no labels and no comment reactions: `add_labels` and
//! `thumbs_down` do nothing, so verdicts come from resolved threads and
//! `/attestmr` commands. Reviewers are Atlassian account ids or `{uuid}`s;
//! Bitbucket Cloud no longer resolves usernames.

use async_trait::async_trait;
use serde_json::{json, Value};

use crate::{check, client, transport, Forge, ForgeComment, ForgeError, MrRef, NewMr, StatusState};

const NAME: &str = "bitbucket";
const API: &str = "https://api.bitbucket.org/2.0";

pub struct Bitbucket {
    api: String,
    /// `workspace/repo_slug`.
    project: String,
    token: String,
    http: reqwest::Client,
}

impl Bitbucket {
    pub fn new(api_base: Option<&str>, project: &str, token: String) -> Result<Self, ForgeError> {
        if project.split('/').count() != 2 || project.starts_with('/') || project.ends_with('/') {
            return Err(ForgeError::Config(format!(
                "Bitbucket project must be workspace/repo, got {project:?}"
            )));
        }
        Ok(Self {
            api: api_base.unwrap_or(API).trim_end_matches('/').to_owned(),
            project: project.to_owned(),
            token,
            http: client()?,
        })
    }

    fn url(&self, path: &str) -> String {
        format!("{}/repositories/{}{path}", self.api, self.project)
    }

    fn pr(&self, mr: &MrRef, rest: &str) -> String {
        self.url(&format!("/pullrequests/{}{rest}", mr.number))
    }

    fn web(&self) -> String {
        format!("https://bitbucket.org/{}", self.project)
    }

    async fn send(&self, req: reqwest::RequestBuilder) -> Result<reqwest::Response, ForgeError> {
        let resp = req
            .bearer_auth(&self.token)
            .send()
            .await
            .map_err(transport(NAME))?;
        check(NAME, resp).await
    }

    async fn json(&self, req: reqwest::RequestBuilder) -> Result<Value, ForgeError> {
        self.send(req).await?.json().await.map_err(transport(NAME))
    }

    /// Every item of a paginated listing, following `next` links.
    async fn all(&self, first: String) -> Result<Vec<Value>, ForgeError> {
        let mut out = Vec::new();
        let mut next = Some(first);
        let mut pages = 0;
        while let Some(url) = next.take() {
            // `next` is a full URL; only follow it on our own API host.
            if !url.starts_with(&self.api) || pages >= 20 {
                break;
            }
            pages += 1;
            let v = self.json(self.http.get(url)).await?;
            out.extend(v["values"].as_array().cloned().unwrap_or_default());
            next = v["next"].as_str().map(String::from);
        }
        Ok(out)
    }

    async fn comment_body(&self, mr: &MrRef, body: Value) -> Result<u64, ForgeError> {
        let v = self
            .json(self.http.post(self.pr(mr, "/comments")).json(&body))
            .await?;
        Ok(v["id"].as_u64().unwrap_or(0))
    }
}

/// Build status keys are limited and must be stable per context.
fn status_key(context: &str) -> String {
    let k: String = context
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' {
                c
            } else {
                '-'
            }
        })
        .collect();
    k.chars().take(40).collect()
}

fn reviewer(user: &str) -> Value {
    let u = user.trim_start_matches('@');
    if u.starts_with('{') {
        json!({ "uuid": u })
    } else {
        json!({ "account_id": u })
    }
}

#[async_trait]
impl Forge for Bitbucket {
    fn name(&self) -> &'static str {
        NAME
    }

    async fn push_branch(&self, repo: &std::path::Path, branch: &str) -> Result<(), ForgeError> {
        // Access tokens push as the fixed user `x-token-auth`.
        crate::push::push(
            repo,
            &format!("{}.git", self.web()),
            branch,
            "x-token-auth",
            &self.token,
        )
        .await
    }

    async fn open_draft(&self, mr: &NewMr) -> Result<MrRef, ForgeError> {
        let body = json!({
            "title": mr.title, "description": mr.body, "draft": true,
            "source": { "branch": { "name": mr.head } },
            "destination": { "branch": { "name": mr.base } },
        });
        let v = self
            .json(self.http.post(self.url("/pullrequests")).json(&body))
            .await?;
        Ok(MrRef {
            number: v["id"].as_u64().unwrap_or(0),
            url: v
                .pointer("/links/html/href")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned(),
            node_id: None,
        })
    }

    async fn update_description(&self, mr: &MrRef, body: &str) -> Result<(), ForgeError> {
        self.send(
            self.http
                .put(self.pr(mr, ""))
                .json(&json!({ "description": body })),
        )
        .await?;
        Ok(())
    }

    async fn mark_ready(&self, mr: &MrRef, title: &str) -> Result<(), ForgeError> {
        self.send(
            self.http
                .put(self.pr(mr, ""))
                .json(&json!({ "title": title, "draft": false })),
        )
        .await?;
        Ok(())
    }

    async fn comment(&self, mr: &MrRef, body: &str) -> Result<u64, ForgeError> {
        self.comment_body(mr, json!({ "content": { "raw": body } }))
            .await
    }

    async fn fetch_change(
        &self,
        repo: &std::path::Path,
        mr: &MrRef,
    ) -> Result<crate::MrInfo, ForgeError> {
        let v = self.json(self.http.get(self.pr(mr, ""))).await?;
        let info = crate::MrInfo {
            title: v["title"].as_str().unwrap_or("").to_owned(),
            description: v["description"].as_str().unwrap_or("").to_owned(),
            head_sha: v
                .pointer("/source/commit/hash")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned(),
            base_ref: v
                .pointer("/destination/branch/name")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned(),
            draft: v["draft"] == true,
            author: v
                .pointer("/author/nickname")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned(),
        };
        let head_branch = v
            .pointer("/source/branch/name")
            .and_then(Value::as_str)
            .unwrap_or("");
        if info.base_ref.is_empty() || head_branch.is_empty() {
            return Err(ForgeError::Config(format!(
                "pull request {} not found",
                mr.number
            )));
        }
        let (head, base) = crate::change_refs(mr.number);
        let base_url = format!("{}.git", self.web());
        crate::push::fetch(
            repo,
            &base_url,
            &[format!("+refs/heads/{}:{base}", info.base_ref)],
            "x-token-auth",
            &self.token,
        )
        .await?;
        // A fork's branch lives in the fork.
        let source = v
            .pointer("/source/repository/full_name")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(|s| format!("https://bitbucket.org/{s}.git"))
            .unwrap_or(base_url);
        crate::push::fetch(
            repo,
            &source,
            &[format!("+refs/heads/{head_branch}:{head}")],
            "x-token-auth",
            &self.token,
        )
        .await?;
        Ok(info)
    }

    async fn update_comment(&self, mr: &MrRef, id: u64, body: &str) -> Result<(), ForgeError> {
        self.send(
            self.http
                .put(self.pr(mr, &format!("/comments/{id}")))
                .json(&json!({ "content": { "raw": body } })),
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
        self.comment_body(
            mr,
            json!({ "content": { "raw": body }, "inline": { "path": path, "to": line } }),
        )
        .await
    }

    async fn add_labels(&self, _mr: &MrRef, _labels: &[String]) -> Result<(), ForgeError> {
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
        let state = match state {
            StatusState::Pending => "INPROGRESS",
            StatusState::Success => "SUCCESSFUL",
            StatusState::Failure => "FAILED",
        };
        let body = json!({
            "key": status_key(context), "name": context, "state": state,
            "description": description.chars().take(255).collect::<String>(),
            "url": url.map(String::from).unwrap_or_else(|| self.web()),
        });
        self.send(
            self.http
                .post(self.url(&format!("/commit/{sha}/statuses/build")))
                .json(&body),
        )
        .await?;
        Ok(())
    }

    async fn request_reviewers(&self, mr: &MrRef, users: &[String]) -> Result<(), ForgeError> {
        if users.is_empty() {
            return Ok(());
        }
        // The update replaces the reviewer list, so keep the ones already there.
        let current = self.json(self.http.get(self.pr(mr, ""))).await?;
        let mut reviewers: Vec<Value> = current["reviewers"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|r| r["uuid"].as_str().map(|u| json!({ "uuid": u })))
            .collect();
        reviewers.extend(users.iter().map(|u| reviewer(u)));
        self.send(
            self.http
                .put(self.pr(mr, ""))
                .json(&json!({ "title": current["title"], "reviewers": reviewers })),
        )
        .await?;
        Ok(())
    }

    async fn comments(&self, mr: &MrRef) -> Result<Vec<ForgeComment>, ForgeError> {
        Ok(self
            .all(self.pr(mr, "/comments?pagelen=100"))
            .await?
            .into_iter()
            .filter(|c| c["deleted"] != json!(true))
            .map(|c| ForgeComment {
                id: c["id"].as_u64().unwrap_or(0),
                author: c
                    .pointer("/user/nickname")
                    .or_else(|| c.pointer("/user/account_id"))
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned(),
                body: c
                    .pointer("/content/raw")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned(),
            })
            .collect())
    }

    async fn thumbs_down(&self, _mr: &MrRef, _comment_id: u64) -> Result<Vec<String>, ForgeError> {
        Ok(Vec::new())
    }

    async fn read_file(&self, path: &str, git_ref: &str) -> Result<Option<String>, ForgeError> {
        match self
            .send(self.http.get(self.url(&format!("/src/{git_ref}/{path}"))))
            .await
        {
            Ok(r) => Ok(Some(r.text().await.map_err(transport(NAME))?)),
            Err(ForgeError::Http { status: 404, .. }) => Ok(None),
            Err(e) => Err(e),
        }
    }

    async fn thread_resolution(&self, mr: &MrRef) -> Result<Vec<(u64, bool)>, ForgeError> {
        Ok(self
            .all(self.pr(mr, "/comments?pagelen=100"))
            .await?
            .into_iter()
            .filter(|c| {
                c["inline"].is_object() && c["parent"].is_null() && c["deleted"] != json!(true)
            })
            .filter_map(|c| Some((c["id"].as_u64()?, c["resolution"].is_object())))
            .collect())
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn status_keys_are_stable_and_short() {
        assert_eq!(
            super::status_key("attestmr/hidden tests"),
            "attestmr-hidden-tests"
        );
        assert_eq!(super::status_key(&"x".repeat(60)).len(), 40);
    }
}
