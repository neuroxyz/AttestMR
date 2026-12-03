//! GitLab REST v4 client (gitlab.com and self-managed), with project or group
//! access tokens.

use async_trait::async_trait;
use serde_json::{json, Value};

use crate::{check, client, transport, Forge, ForgeComment, ForgeError, MrRef, NewMr, StatusState};

const NAME: &str = "gitlab";
const DRAFT: &str = "Draft: ";

pub struct GitLab {
    api: String,
    /// `group/project`, URL-encoded for paths.
    project: String,
    token: String,
    http: reqwest::Client,
}

fn encode(path: &str) -> String {
    path.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                (b as char).to_string()
            }
            other => format!("%{other:02X}"),
        })
        .collect()
}

impl GitLab {
    /// `api_base` is `https://gitlab.com/api/v4` or `https://HOST/api/v4`.
    pub fn new(api_base: Option<&str>, project: &str, token: String) -> Result<Self, ForgeError> {
        if !project.contains('/') {
            return Err(ForgeError::Config(format!(
                "GitLab project must be group/project, got {project:?}"
            )));
        }
        Ok(Self {
            api: api_base
                .unwrap_or("https://gitlab.com/api/v4")
                .trim_end_matches('/')
                .to_owned(),
            project: encode(project),
            token,
            http: client()?,
        })
    }

    fn url(&self, path: &str) -> String {
        format!("{}/projects/{}{path}", self.api, self.project)
    }

    async fn send(&self, req: reqwest::RequestBuilder) -> Result<reqwest::Response, ForgeError> {
        let resp = req
            .header("PRIVATE-TOKEN", &self.token)
            .send()
            .await
            .map_err(transport(NAME))?;
        check(NAME, resp).await
    }

    async fn json(&self, req: reqwest::RequestBuilder) -> Result<Value, ForgeError> {
        self.send(req).await?.json().await.map_err(transport(NAME))
    }

    fn mr(&self, mr: &MrRef, rest: &str) -> String {
        self.url(&format!("/merge_requests/{}{rest}", mr.number))
    }

    async fn user_id(&self, username: &str) -> Result<Option<u64>, ForgeError> {
        let v = self
            .json(
                self.http
                    .get(format!("{}/users?username={}", self.api, encode(username))),
            )
            .await?;
        Ok(v.as_array()
            .and_then(|a| a.first())
            .and_then(|u| u["id"].as_u64()))
    }

    async fn group_id(&self, path: &str) -> Result<Option<u64>, ForgeError> {
        match self
            .send(
                self.http
                    .get(format!("{}/groups/{}", self.api, encode(path))),
            )
            .await
        {
            Ok(r) => Ok(r.json::<Value>().await.map_err(transport(NAME))?["id"].as_u64()),
            Err(ForgeError::Http { status: 404, .. }) => Ok(None),
            Err(e) => Err(e),
        }
    }

    fn web_url(&self) -> String {
        self.api.trim_end_matches("/api/v4").to_owned()
    }
}

#[async_trait]
impl Forge for GitLab {
    fn name(&self) -> &'static str {
        NAME
    }

    async fn push_branch(&self, repo: &std::path::Path, branch: &str) -> Result<(), ForgeError> {
        let project = self.project.replace("%2F", "/");
        let url = format!("{}/{project}.git", self.web_url());
        // GitLab accepts any non-blank username with a project or group token.
        crate::push::push(repo, &url, branch, "attestmr", &self.token).await
    }

    async fn open_draft(&self, mr: &NewMr) -> Result<MrRef, ForgeError> {
        let body = json!({ "source_branch": mr.head, "target_branch": mr.base, "title": format!("{DRAFT}{}", mr.title), "description": mr.body });
        let v = self
            .json(self.http.post(self.url("/merge_requests")).json(&body))
            .await?;
        Ok(MrRef {
            number: v["iid"].as_u64().unwrap_or(0),
            url: v["web_url"].as_str().unwrap_or("").to_owned(),
            node_id: None,
        })
    }

    async fn update_description(&self, mr: &MrRef, body: &str) -> Result<(), ForgeError> {
        self.send(
            self.http
                .put(self.mr(mr, ""))
                .json(&json!({ "description": body })),
        )
        .await?;
        Ok(())
    }

    async fn mark_ready(&self, mr: &MrRef, title: &str) -> Result<(), ForgeError> {
        // A merge request is a draft while its title starts with "Draft:".
        let clean = title
            .trim_start_matches(DRAFT)
            .trim_start_matches("Draft:")
            .trim();
        self.send(
            self.http
                .put(self.mr(mr, ""))
                .json(&json!({ "title": clean })),
        )
        .await?;
        Ok(())
    }

    async fn comment(&self, mr: &MrRef, body: &str) -> Result<u64, ForgeError> {
        let v = self
            .json(
                self.http
                    .post(self.mr(mr, "/notes"))
                    .json(&json!({ "body": body })),
            )
            .await?;
        Ok(v["id"].as_u64().unwrap_or(0))
    }

    async fn fetch_change(
        &self,
        repo: &std::path::Path,
        mr: &MrRef,
    ) -> Result<crate::MrInfo, ForgeError> {
        let v = self.json(self.http.get(self.mr(mr, ""))).await?;
        let info = crate::MrInfo {
            title: v["title"].as_str().unwrap_or("").to_owned(),
            description: v["description"].as_str().unwrap_or("").to_owned(),
            head_sha: v["sha"].as_str().unwrap_or("").to_owned(),
            base_ref: v["target_branch"].as_str().unwrap_or("").to_owned(),
            draft: v["draft"] == true || v["work_in_progress"] == true,
            author: v
                .pointer("/author/username")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned(),
        };
        if info.base_ref.is_empty() {
            return Err(ForgeError::Config(format!(
                "merge request {} not found",
                mr.number
            )));
        }
        let project = self.project.replace("%2F", "/");
        let url = format!("{}/{project}.git", self.web_url());
        // GitLab keeps every merge request's head, forks included, here.
        let refspecs = crate::push::change_refspecs(
            mr.number,
            &format!("refs/merge-requests/{}/head", mr.number),
            &info.base_ref,
        );
        crate::push::fetch(repo, &url, &refspecs, "attestmr", &self.token).await?;
        Ok(info)
    }

    async fn update_comment(&self, mr: &MrRef, id: u64, body: &str) -> Result<(), ForgeError> {
        self.send(
            self.http
                .put(self.mr(mr, &format!("/notes/{id}")))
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
        // diff_refs are filled in shortly after the merge request is created.
        let mut refs = Value::Null;
        for attempt in 0..5 {
            let v = self.json(self.http.get(self.mr(mr, ""))).await?;
            refs = v["diff_refs"].clone();
            if refs["head_sha"].is_string() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(500 * (attempt + 1))).await;
        }
        if !refs["head_sha"].is_string() {
            return Err(ForgeError::Config(
                "merge request has no diff refs yet".into(),
            ));
        }
        let payload = json!({
            "body": body,
            "position": {
                "position_type": "text",
                "base_sha": refs["base_sha"], "start_sha": refs["start_sha"], "head_sha": refs["head_sha"],
                "new_path": path, "old_path": path, "new_line": line
            }
        });
        let v = self
            .json(self.http.post(self.mr(mr, "/discussions")).json(&payload))
            .await?;
        Ok(v.pointer("/notes/0/id")
            .and_then(Value::as_u64)
            .unwrap_or(0))
    }

    async fn add_labels(&self, mr: &MrRef, labels: &[String]) -> Result<(), ForgeError> {
        self.send(
            self.http
                .put(self.mr(mr, ""))
                .json(&json!({ "add_labels": labels.join(",") })),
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
        let state = match state {
            StatusState::Pending => "pending",
            StatusState::Success => "success",
            StatusState::Failure => "failed",
        };
        let mut body = json!({ "state": state, "name": context, "description": description.chars().take(255).collect::<String>() });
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
        let (groups, people): (Vec<&String>, Vec<&String>) =
            users.iter().partition(|u| u.contains('/'));
        let mut user_ids = Vec::new();
        let mut usernames = Vec::new();
        for u in people {
            let name = u.trim_start_matches('@');
            if let Some(id) = self.user_id(name).await? {
                user_ids.push(id);
                usernames.push(name.to_owned());
            }
        }
        let mut group_ids = Vec::new();
        for g in groups {
            if let Some(id) = self.group_id(g.trim_start_matches('@')).await? {
                group_ids.push(id);
            }
        }
        if !user_ids.is_empty() {
            self.send(
                self.http
                    .put(self.mr(mr, ""))
                    .json(&json!({ "reviewer_ids": user_ids })),
            )
            .await?;
        }
        if usernames.is_empty() && group_ids.is_empty() {
            return Ok(());
        }
        // Approval rules need Premium or Ultimate; on Free the reviewers above are what we can do.
        let rule = json!({ "name": "AttestMR required approvers", "approvals_required": 1, "usernames": usernames, "group_ids": group_ids });
        match self
            .send(self.http.post(self.mr(mr, "/approval_rules")).json(&rule))
            .await
        {
            Ok(_)
            | Err(ForgeError::Http {
                status: 403 | 404, ..
            }) => Ok(()),
            Err(e) => Err(e),
        }
    }

    async fn comments(&self, mr: &MrRef) -> Result<Vec<ForgeComment>, ForgeError> {
        let mut out = Vec::new();
        for page in 1..=20 {
            let v = self
                .json(
                    self.http
                        .get(self.mr(mr, &format!("/notes?per_page=100&page={page}&sort=asc"))),
                )
                .await?;
            let items = v.as_array().cloned().unwrap_or_default();
            let n = items.len();
            out.extend(
                items
                    .into_iter()
                    .filter(|c| c["system"] != json!(true))
                    .map(|c| ForgeComment {
                        id: c["id"].as_u64().unwrap_or(0),
                        author: c
                            .pointer("/author/username")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_owned(),
                        body: c["body"].as_str().unwrap_or("").to_owned(),
                    }),
            );
            if n < 100 {
                break;
            }
        }
        Ok(out)
    }

    async fn thumbs_down(&self, mr: &MrRef, comment_id: u64) -> Result<Vec<String>, ForgeError> {
        let v = self
            .json(
                self.http
                    .get(self.mr(mr, &format!("/notes/{comment_id}/award_emoji"))),
            )
            .await?;
        Ok(v.as_array()
            .into_iter()
            .flatten()
            .filter(|a| matches!(a["name"].as_str(), Some("thumbsdown" | "-1")))
            .filter_map(|a| {
                a.pointer("/user/username")
                    .and_then(Value::as_str)
                    .map(String::from)
            })
            .collect())
    }

    async fn read_file(&self, path: &str, git_ref: &str) -> Result<Option<String>, ForgeError> {
        match self
            .send(self.http.get(self.url(&format!(
                "/repository/files/{}/raw?ref={}",
                encode(path),
                encode(git_ref)
            ))))
            .await
        {
            Ok(r) => Ok(Some(r.text().await.map_err(transport(NAME))?)),
            Err(ForgeError::Http { status: 404, .. }) => Ok(None),
            Err(e) => Err(e),
        }
    }

    async fn thread_resolution(&self, mr: &MrRef) -> Result<Vec<(u64, bool)>, ForgeError> {
        let mut out = Vec::new();
        for page in 1..=20 {
            let v = self
                .json(
                    self.http
                        .get(self.mr(mr, &format!("/discussions?per_page=100&page={page}"))),
                )
                .await?;
            let items = v.as_array().cloned().unwrap_or_default();
            let n = items.len();
            for d in &items {
                let first = &d["notes"][0];
                if first["resolvable"] == json!(true) {
                    if let (Some(id), Some(resolved)) =
                        (first["id"].as_u64(), first["resolved"].as_bool())
                    {
                        out.push((id, resolved));
                    }
                }
            }
            if n < 100 {
                break;
            }
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn paths_are_url_encoded() {
        assert_eq!(super::encode("group/sub/project"), "group%2Fsub%2Fproject");
        assert_eq!(super::encode(".github/CODEOWNERS"), ".github%2FCODEOWNERS");
    }
}
