//! An in-memory forge that records every call. It has no merge operation,
//! because the `Forge` trait has none.

use std::path::Path;
use std::sync::{Mutex, PoisonError};

use async_trait::async_trait;
use attestmr_forge::{Forge, ForgeComment, ForgeError, MrRef, NewMr, StatusState};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ForgeCall {
    Push {
        branch: String,
    },
    OpenDraft(NewMr),
    UpdateDescription {
        mr: u64,
        body: String,
    },
    MarkReady {
        mr: u64,
        title: String,
    },
    Comment {
        mr: u64,
        body: String,
    },
    UpdateComment {
        mr: u64,
        id: u64,
        body: String,
    },
    Inline {
        mr: u64,
        path: String,
        line: u32,
        body: String,
    },
    Labels {
        mr: u64,
        labels: Vec<String>,
    },
    Status {
        sha: String,
        state: StatusState,
        context: String,
        description: String,
    },
    Reviewers {
        mr: u64,
        users: Vec<String>,
    },
}

#[derive(Default)]
pub struct FakeForge {
    calls: Mutex<Vec<ForgeCall>>,
    comments: Mutex<Vec<ForgeComment>>,
    /// (comment id, username) pairs.
    thumbs_down: Mutex<Vec<(u64, String)>>,
    /// (path, content) served by `read_file`.
    files: Mutex<Vec<(String, String)>>,
    /// (comment id, resolved) served by `thread_resolution`.
    threads: Mutex<Vec<(u64, bool)>>,
}

impl FakeForge {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn calls(&self) -> Vec<ForgeCall> {
        lock(&self.calls).clone()
    }

    /// A comment written by someone else on the merge request.
    pub fn add_comment(&self, author: &str, body: &str) -> u64 {
        let mut c = lock(&self.comments);
        let id = 1000 + c.len() as u64;
        c.push(ForgeComment {
            id,
            author: author.to_owned(),
            body: body.to_owned(),
        });
        id
    }

    pub fn add_thumbs_down(&self, comment_id: u64, user: &str) {
        lock(&self.thumbs_down).push((comment_id, user.to_owned()));
    }

    pub fn set_thread(&self, comment_id: u64, resolved: bool) {
        let mut t = lock(&self.threads);
        t.retain(|(c, _)| *c != comment_id);
        t.push((comment_id, resolved));
    }

    pub fn add_file(&self, path: &str, content: &str) {
        lock(&self.files).push((path.to_owned(), content.to_owned()));
    }

    fn record(&self, call: ForgeCall) {
        lock(&self.calls).push(call);
    }
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

#[async_trait]
impl Forge for FakeForge {
    fn name(&self) -> &'static str {
        "fake"
    }

    async fn push_branch(&self, _repo: &Path, branch: &str) -> Result<(), ForgeError> {
        self.record(ForgeCall::Push {
            branch: branch.to_owned(),
        });
        Ok(())
    }

    async fn open_draft(&self, mr: &NewMr) -> Result<MrRef, ForgeError> {
        self.record(ForgeCall::OpenDraft(mr.clone()));
        Ok(MrRef {
            number: 1,
            url: "https://forge.test/mr/1".into(),
            node_id: Some("MR_1".into()),
        })
    }

    async fn update_description(&self, mr: &MrRef, body: &str) -> Result<(), ForgeError> {
        self.record(ForgeCall::UpdateDescription {
            mr: mr.number,
            body: body.to_owned(),
        });
        Ok(())
    }

    async fn mark_ready(&self, mr: &MrRef, title: &str) -> Result<(), ForgeError> {
        self.record(ForgeCall::MarkReady {
            mr: mr.number,
            title: title.to_owned(),
        });
        Ok(())
    }

    async fn comment(&self, mr: &MrRef, body: &str) -> Result<u64, ForgeError> {
        self.record(ForgeCall::Comment {
            mr: mr.number,
            body: body.to_owned(),
        });
        Ok(lock(&self.calls).len() as u64)
    }

    async fn fetch_change(
        &self,
        _repo: &Path,
        mr: &MrRef,
    ) -> Result<attestmr_forge::MrInfo, ForgeError> {
        Err(ForgeError::Config(format!(
            "the fake forge has no merge request {}",
            mr.number
        )))
    }

    async fn update_comment(&self, mr: &MrRef, id: u64, body: &str) -> Result<(), ForgeError> {
        self.record(ForgeCall::UpdateComment {
            mr: mr.number,
            id,
            body: body.to_owned(),
        });
        Ok(())
    }

    async fn inline_comment(
        &self,
        mr: &MrRef,
        path: &str,
        line: u32,
        body: &str,
    ) -> Result<u64, ForgeError> {
        self.record(ForgeCall::Inline {
            mr: mr.number,
            path: path.to_owned(),
            line,
            body: body.to_owned(),
        });
        Ok(lock(&self.calls).len() as u64)
    }

    async fn add_labels(&self, mr: &MrRef, labels: &[String]) -> Result<(), ForgeError> {
        self.record(ForgeCall::Labels {
            mr: mr.number,
            labels: labels.to_vec(),
        });
        Ok(())
    }

    async fn set_status(
        &self,
        sha: &str,
        state: StatusState,
        context: &str,
        description: &str,
        _url: Option<&str>,
    ) -> Result<(), ForgeError> {
        self.record(ForgeCall::Status {
            sha: sha.to_owned(),
            state,
            context: context.to_owned(),
            description: description.to_owned(),
        });
        Ok(())
    }

    async fn request_reviewers(&self, mr: &MrRef, users: &[String]) -> Result<(), ForgeError> {
        self.record(ForgeCall::Reviewers {
            mr: mr.number,
            users: users.to_vec(),
        });
        Ok(())
    }

    async fn comments(&self, _mr: &MrRef) -> Result<Vec<ForgeComment>, ForgeError> {
        Ok(lock(&self.comments).clone())
    }

    async fn thumbs_down(&self, _mr: &MrRef, comment_id: u64) -> Result<Vec<String>, ForgeError> {
        Ok(lock(&self.thumbs_down)
            .iter()
            .filter(|(c, _)| *c == comment_id)
            .map(|(_, u)| u.clone())
            .collect())
    }

    async fn read_file(&self, path: &str, _git_ref: &str) -> Result<Option<String>, ForgeError> {
        Ok(lock(&self.files)
            .iter()
            .find(|(p, _)| p == path)
            .map(|(_, c)| c.clone()))
    }

    async fn thread_resolution(&self, _mr: &MrRef) -> Result<Vec<(u64, bool)>, ForgeError> {
        Ok(lock(&self.threads).clone())
    }
}
