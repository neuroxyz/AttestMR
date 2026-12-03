//! Azure DevOps Services REST 7.1 client (and Azure DevOps Server at the same
//! API version), with a personal access token.
//!
//! Comments are pull request threads: a comment's id here is its thread's
//! id, and replies get `thread << 20 | comment`. Azure has no thumbs-down
//! reaction, so verdicts come from thread status and `/attestmr` commands.
//! Reviewers are identity GUIDs, or names looked up on dev.azure.com.

use async_trait::async_trait;
use base64::Engine;
use serde_json::{json, Value};

use crate::{check, client, transport, Forge, ForgeComment, ForgeError, MrRef, NewMr, StatusState};

const NAME: &str = "azure_devops";
const VERSION: &str = "api-version=7.1";
/// Pull request descriptions are limited to 4000 characters.
const MAX_DESCRIPTION: usize = 4000;

pub struct AzureDevOps {
    /// `https://dev.azure.com` or a server's collection URL.
    base: String,
    org: String,
    project: String,
    repo: String,
    auth: String,
    token: String,
    http: reqwest::Client,
}

fn encode(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                (b as char).to_string()
            }
            other => format!("%{other:02X}"),
        })
        .collect()
}

fn description(body: &str) -> String {
    if body.chars().count() <= MAX_DESCRIPTION {
        return body.to_owned();
    }
    let note =
        "\n\n_Cut to Azure DevOps' 4000-character limit; `attestmr report <run>` has the rest._";
    let keep = MAX_DESCRIPTION - note.chars().count();
    format!("{}{note}", body.chars().take(keep).collect::<String>())
}

fn is_guid(s: &str) -> bool {
    s.len() == 36
        && s.chars().enumerate().all(|(i, c)| {
            if [8, 13, 18, 23].contains(&i) {
                c == '-'
            } else {
                c.is_ascii_hexdigit()
            }
        })
}

/// The comment id for a thread's comment; the first comment is the thread.
fn comment_id(thread: u64, comment: u64) -> u64 {
    if comment <= 1 {
        thread
    } else {
        (thread << 20) | comment
    }
}

impl AzureDevOps {
    /// `project` is `organization/project/repository`.
    pub fn new(base: Option<&str>, project: &str, token: String) -> Result<Self, ForgeError> {
        let parts: Vec<&str> = project.split('/').collect();
        let [org, proj, repo] = parts.as_slice() else {
            return Err(ForgeError::Config(format!(
                "Azure DevOps project must be organization/project/repository, got {project:?}"
            )));
        };
        if [org, proj, repo].iter().any(|p| p.is_empty()) {
            return Err(ForgeError::Config(format!(
                "empty part in Azure DevOps project {project:?}"
            )));
        }
        let basic = base64::engine::general_purpose::STANDARD.encode(format!(":{token}"));
        Ok(Self {
            base: base
                .unwrap_or("https://dev.azure.com")
                .trim_end_matches('/')
                .to_owned(),
            org: (*org).to_owned(),
            project: (*proj).to_owned(),
            repo: (*repo).to_owned(),
            auth: format!("Basic {basic}"),
            token,
            http: client()?,
        })
    }

    fn repo_url(&self, path: &str) -> String {
        let sep = if path.contains('?') { '&' } else { '?' };
        format!(
            "{}/{}/{}/_apis/git/repositories/{}{path}{sep}{VERSION}",
            self.base,
            encode(&self.org),
            encode(&self.project),
            encode(&self.repo)
        )
    }

    fn pr(&self, mr: &MrRef, rest: &str) -> String {
        self.repo_url(&format!("/pullrequests/{}{rest}", mr.number))
    }

    fn web(&self) -> String {
        format!(
            "{}/{}/{}/_git/{}",
            self.base,
            encode(&self.org),
            encode(&self.project),
            encode(&self.repo)
        )
    }

    async fn send(&self, req: reqwest::RequestBuilder) -> Result<reqwest::Response, ForgeError> {
        let resp = req
            .header(reqwest::header::AUTHORIZATION, &self.auth)
            .send()
            .await
            .map_err(transport(NAME))?;
        check(NAME, resp).await
    }

    async fn json(&self, req: reqwest::RequestBuilder) -> Result<Value, ForgeError> {
        self.send(req).await?.json().await.map_err(transport(NAME))
    }

    async fn thread(
        &self,
        mr: &MrRef,
        body: &str,
        context: Option<Value>,
    ) -> Result<u64, ForgeError> {
        let mut t = json!({
            "comments": [{ "parentCommentId": 0, "content": body, "commentType": 1 }],
            "status": 1,
        });
        if let Some(c) = context {
            t["threadContext"] = c;
        }
        let v = self
            .json(self.http.post(self.pr(mr, "/threads")).json(&t))
            .await?;
        Ok(v["id"].as_u64().unwrap_or(0))
    }

    async fn threads(&self, mr: &MrRef) -> Result<Vec<Value>, ForgeError> {
        let v = self.json(self.http.get(self.pr(mr, "/threads"))).await?;
        Ok(v["value"].as_array().cloned().unwrap_or_default())
    }

    /// Identity id for a name or email; only dev.azure.com has the search API.
    async fn identity(&self, user: &str) -> Result<Option<String>, ForgeError> {
        if is_guid(user) {
            return Ok(Some(user.to_owned()));
        }
        if self.base != "https://dev.azure.com" {
            return Ok(None);
        }
        let url = format!(
            "https://vssps.dev.azure.com/{}/_apis/identities?searchFilter=General&filterValue={}&queryMembership=None&{VERSION}",
            encode(&self.org),
            encode(user)
        );
        let v = self.json(self.http.get(url)).await?;
        Ok(v.pointer("/value/0/id")
            .and_then(Value::as_str)
            .map(String::from))
    }
}

#[async_trait]
impl Forge for AzureDevOps {
    fn name(&self) -> &'static str {
        NAME
    }

    async fn push_branch(&self, repo: &std::path::Path, branch: &str) -> Result<(), ForgeError> {
        // Any user name works with a personal access token.
        crate::push::push(repo, &self.web(), branch, "attestmr", &self.token).await
    }

    async fn open_draft(&self, mr: &NewMr) -> Result<MrRef, ForgeError> {
        let body = json!({
            "sourceRefName": format!("refs/heads/{}", mr.head),
            "targetRefName": format!("refs/heads/{}", mr.base),
            "title": mr.title, "description": description(&mr.body), "isDraft": true,
        });
        let v = self
            .json(self.http.post(self.repo_url("/pullrequests")).json(&body))
            .await?;
        let number = v["pullRequestId"].as_u64().unwrap_or(0);
        Ok(MrRef {
            number,
            url: format!("{}/pullrequest/{number}", self.web()),
            node_id: None,
        })
    }

    async fn update_description(&self, mr: &MrRef, body: &str) -> Result<(), ForgeError> {
        self.send(
            self.http
                .patch(self.pr(mr, ""))
                .json(&json!({ "description": description(body) })),
        )
        .await?;
        Ok(())
    }

    async fn mark_ready(&self, mr: &MrRef, title: &str) -> Result<(), ForgeError> {
        self.send(
            self.http
                .patch(self.pr(mr, ""))
                .json(&json!({ "isDraft": false, "title": title })),
        )
        .await?;
        Ok(())
    }

    async fn comment(&self, mr: &MrRef, body: &str) -> Result<u64, ForgeError> {
        self.thread(mr, body, None).await
    }

    async fn fetch_change(
        &self,
        repo: &std::path::Path,
        mr: &MrRef,
    ) -> Result<crate::MrInfo, ForgeError> {
        let v = self.json(self.http.get(self.pr(mr, ""))).await?;
        let branch = |k: &str| {
            v[k].as_str()
                .unwrap_or("")
                .trim_start_matches("refs/heads/")
                .to_owned()
        };
        let info = crate::MrInfo {
            title: v["title"].as_str().unwrap_or("").to_owned(),
            description: v["description"].as_str().unwrap_or("").to_owned(),
            head_sha: v
                .pointer("/lastMergeSourceCommit/commitId")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned(),
            base_ref: branch("targetRefName"),
            draft: v["isDraft"] == true,
            author: v
                .pointer("/createdBy/uniqueName")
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
        let (head, base) = crate::change_refs(mr.number);
        crate::push::fetch(
            repo,
            &self.web(),
            &[format!("+refs/heads/{}:{base}", info.base_ref)],
            "attestmr",
            &self.token,
        )
        .await?;
        // A fork's branch lives in the fork.
        let source = v
            .pointer("/forkSource/repository/remoteUrl")
            .and_then(Value::as_str)
            .map_or_else(|| self.web(), String::from);
        let source_ref = v["sourceRefName"].as_str().unwrap_or("");
        if source_ref.is_empty() {
            return Err(ForgeError::Config(format!(
                "pull request {} has no source branch",
                mr.number
            )));
        }
        crate::push::fetch(
            repo,
            &source,
            &[format!("+{source_ref}:{head}")],
            "attestmr",
            &self.token,
        )
        .await?;
        Ok(info)
    }

    async fn update_comment(&self, mr: &MrRef, id: u64, body: &str) -> Result<(), ForgeError> {
        // The id packs the thread and the comment (see `comment_id`).
        let (thread, comment) = if id >= 1 << 20 {
            (id >> 20, id & ((1 << 20) - 1))
        } else {
            (id, 1)
        };
        self.send(
            self.http
                .patch(self.pr(mr, &format!("/threads/{thread}/comments/{comment}")))
                .json(&json!({ "content": body })),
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
        let context = json!({
            "filePath": format!("/{}", path.trim_start_matches('/')),
            "rightFileStart": { "line": line, "offset": 1 },
            "rightFileEnd": { "line": line, "offset": 1 },
        });
        self.thread(mr, body, Some(context)).await
    }

    async fn add_labels(&self, mr: &MrRef, labels: &[String]) -> Result<(), ForgeError> {
        for l in labels {
            self.send(
                self.http
                    .post(self.pr(mr, "/labels"))
                    .json(&json!({ "name": l })),
            )
            .await?;
        }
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
            StatusState::Pending => "pending",
            StatusState::Success => "succeeded",
            StatusState::Failure => "failed",
        };
        let mut body = json!({
            "state": state,
            "description": description.chars().take(255).collect::<String>(),
            "context": { "name": context, "genre": "attestmr" },
        });
        if let Some(u) = url {
            body["targetUrl"] = json!(u);
        }
        self.send(
            self.http
                .post(self.repo_url(&format!("/commits/{sha}/statuses")))
                .json(&body),
        )
        .await?;
        Ok(())
    }

    async fn request_reviewers(&self, mr: &MrRef, users: &[String]) -> Result<(), ForgeError> {
        for u in users {
            let Some(id) = self.identity(u.trim_start_matches('@')).await? else {
                continue;
            };
            self.send(
                self.http
                    .put(self.pr(mr, &format!("/reviewers/{id}")))
                    .json(&json!({ "id": id, "vote": 0, "isRequired": true })),
            )
            .await?;
        }
        Ok(())
    }

    async fn comments(&self, mr: &MrRef) -> Result<Vec<ForgeComment>, ForgeError> {
        let mut out = Vec::new();
        for t in self.threads(mr).await? {
            let Some(thread) = t["id"].as_u64() else {
                continue;
            };
            for c in t["comments"].as_array().into_iter().flatten() {
                if c["commentType"] == json!("system") || c["isDeleted"] == json!(true) {
                    continue;
                }
                out.push(ForgeComment {
                    id: comment_id(thread, c["id"].as_u64().unwrap_or(1)),
                    author: c
                        .pointer("/author/uniqueName")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_owned(),
                    body: c["content"].as_str().unwrap_or("").to_owned(),
                });
            }
        }
        out.sort_by_key(|c| c.id);
        Ok(out)
    }

    async fn thumbs_down(&self, _mr: &MrRef, _comment_id: u64) -> Result<Vec<String>, ForgeError> {
        Ok(Vec::new())
    }

    async fn read_file(&self, path: &str, git_ref: &str) -> Result<Option<String>, ForgeError> {
        let kind = if git_ref.len() == 40 && git_ref.chars().all(|c| c.is_ascii_hexdigit()) {
            "commit"
        } else {
            "branch"
        };
        let url = self.repo_url(&format!(
            "/items?path={}&versionDescriptor.version={}&versionDescriptor.versionType={kind}&$format=octetStream",
            encode(&format!("/{}", path.trim_start_matches('/'))),
            encode(git_ref)
        ));
        match self.send(self.http.get(url)).await {
            Ok(r) => Ok(Some(r.text().await.map_err(transport(NAME))?)),
            Err(ForgeError::Http { status: 404, .. }) => Ok(None),
            Err(e) => Err(e),
        }
    }

    async fn thread_resolution(&self, mr: &MrRef) -> Result<Vec<(u64, bool)>, ForgeError> {
        Ok(self
            .threads(mr)
            .await?
            .into_iter()
            .filter(|t| t["threadContext"].is_object() && t["isDeleted"] != json!(true))
            .filter_map(|t| {
                let open = matches!(
                    t["status"].as_str(),
                    Some("active" | "pending" | "unknown") | None
                );
                Some((t["id"].as_u64()?, !open))
            })
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_descriptions_are_cut_with_a_note() {
        let d = description(&"x".repeat(5000));
        assert_eq!(d.chars().count(), MAX_DESCRIPTION);
        assert!(d.ends_with("has the rest._"));
        assert_eq!(description("short"), "short");
    }

    #[test]
    fn guids_and_reply_ids() {
        assert!(is_guid("19d9411e-9a34-45bb-b985-d24d9d87c0c9"));
        assert!(!is_guid("someone@example.com"));
        assert_eq!(comment_id(7, 1), 7);
        assert_ne!(comment_id(7, 2), comment_id(8, 1));
    }
}
