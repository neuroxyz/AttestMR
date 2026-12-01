//! One git worktree per run, on branch `proofgate/<run-id>-<slug>`.
//!
//! Every git invocation disables hooks, fsmonitor and signing: the worktree
//! holds agent-written, untrusted content, and git must not execute anything
//! from it.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use tokio::process::Command;

use crate::error::WorkerError;

const SAFE: [&str; 8] = [
    "-c",
    "core.hooksPath=/dev/null",
    "-c",
    "core.fsmonitor=false",
    "-c",
    "commit.gpgsign=false",
    "-c",
    "core.quotePath=false",
];

pub(crate) async fn git(dir: &Path, args: &[&str]) -> Result<String, WorkerError> {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(SAFE)
        .args(args)
        .stdin(std::process::Stdio::null())
        .output()
        .await?;
    if !out.status.success() {
        return Err(WorkerError::Git {
            command: args.first().copied().unwrap_or("").to_owned(),
            message: String::from_utf8_lossy(&out.stderr)
                .trim()
                .chars()
                .take(1000)
                .collect(),
        });
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// Lowercase, dash-separated, at most 40 characters; safe in a branch name.
pub fn slug(text: &str) -> String {
    let mut s = String::new();
    for c in text.chars() {
        if c.is_ascii_alphanumeric() {
            s.push(c.to_ascii_lowercase());
        } else if !s.ends_with('-') && !s.is_empty() {
            s.push('-');
        }
        if s.len() >= 40 {
            break;
        }
    }
    let s = s.trim_matches('-').to_owned();
    if s.is_empty() {
        "change".to_owned()
    } else {
        s
    }
}

pub fn branch_name(run_id: &str, slug: &str) -> String {
    format!("proofgate/{run_id}-{slug}")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChangeKind {
    Added,
    Modified,
    Deleted,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Change {
    /// Relative to the worktree root, `/`-separated.
    pub path: String,
    pub kind: ChangeKind,
}

#[derive(Debug, Clone)]
pub struct Worktree {
    pub repo: PathBuf,
    pub path: PathBuf,
    pub branch: String,
    /// Content of the `.git` pointer file when created, to detect tampering.
    gitfile: String,
}

impl Worktree {
    /// Creates the worktree, or reuses it when resuming the same run.
    pub async fn create(
        repo: &Path,
        root: &Path,
        run_id: &str,
        slug: &str,
        base_ref: &str,
    ) -> Result<Self, WorkerError> {
        let path = root.join(run_id);
        let branch = branch_name(run_id, slug);
        if !path.join(".git").is_file() {
            std::fs::create_dir_all(root)?;
            let exists = git(
                repo,
                &[
                    "rev-parse",
                    "--verify",
                    "--quiet",
                    &format!("refs/heads/{branch}"),
                ],
            )
            .await
            .is_ok();
            let target = path.to_string_lossy().into_owned();
            if exists {
                git(repo, &["worktree", "add", &target, &branch]).await?;
            } else {
                git(repo, &["worktree", "add", "-b", &branch, &target, base_ref]).await?;
            }
        }
        let gitfile = std::fs::read_to_string(path.join(".git"))?;
        Ok(Self {
            repo: repo.to_owned(),
            path,
            branch,
            gitfile,
        })
    }

    /// The `.git` pointer is unchanged. Checked before running git on agent output.
    pub fn gitfile_intact(&self) -> bool {
        std::fs::symlink_metadata(self.path.join(".git")).is_ok_and(|m| m.is_file())
            && std::fs::read_to_string(self.path.join(".git")).is_ok_and(|c| c == self.gitfile)
    }

    pub async fn changes(&self) -> Result<Vec<Change>, WorkerError> {
        if !self.gitfile_intact() {
            return Err(WorkerError::GitTampered);
        }
        let out = git(
            &self.path,
            &[
                "status",
                "--porcelain=v1",
                "-z",
                "--untracked-files=all",
                "--no-renames",
            ],
        )
        .await?;
        let mut changes = Vec::new();
        for entry in out.split('\0').filter(|e| e.len() > 3) {
            let (code, path) = entry.split_at(3);
            let code = code.trim();
            let kind = if code.contains('D') {
                ChangeKind::Deleted
            } else if code == "??" || code.contains('A') {
                ChangeKind::Added
            } else {
                ChangeKind::Modified
            };
            changes.push(Change {
                path: path.to_owned(),
                kind,
            });
        }
        changes.sort_by(|a, b| a.path.cmp(&b.path));
        Ok(changes)
    }

    /// Undoes changes to `paths`: tracked files are restored, new files removed.
    pub async fn revert(&self, changes: &[Change]) -> Result<(), WorkerError> {
        for c in changes {
            match c.kind {
                ChangeKind::Added => {
                    let p = self.path.join(&c.path);
                    if std::fs::symlink_metadata(&p).is_ok_and(|m| m.is_dir()) {
                        std::fs::remove_dir_all(&p)?;
                    } else if std::fs::symlink_metadata(&p).is_ok() {
                        std::fs::remove_file(&p)?;
                    }
                }
                ChangeKind::Modified | ChangeKind::Deleted => {
                    git(&self.path, &["checkout", "HEAD", "--", &c.path]).await?;
                }
            }
        }
        Ok(())
    }

    /// Discards every uncommitted change.
    pub async fn reset(&self) -> Result<(), WorkerError> {
        if !self.gitfile_intact() {
            std::fs::write(self.path.join(".git"), &self.gitfile)?;
        }
        git(&self.path, &["reset", "--hard", "--quiet", "HEAD"]).await?;
        git(&self.path, &["clean", "-fdq"]).await?;
        Ok(())
    }

    /// Commits all remaining changes as the bot. Returns the new commit, if any.
    pub async fn commit(
        &self,
        message: &str,
        name: &str,
        email: &str,
    ) -> Result<Option<String>, WorkerError> {
        git(&self.path, &["add", "-A"]).await?;
        if git(&self.path, &["diff", "--cached", "--quiet"])
            .await
            .is_ok()
        {
            return Ok(None);
        }
        let user = format!("user.name={name}");
        let mail = format!("user.email={email}");
        git(
            &self.path,
            &[
                "-c",
                &user,
                "-c",
                &mail,
                "commit",
                "--quiet",
                "--no-verify",
                "-m",
                message,
            ],
        )
        .await?;
        Ok(Some(
            git(&self.path, &["rev-parse", "HEAD"])
                .await?
                .trim()
                .to_owned(),
        ))
    }

    /// Removes the worktree directory; the branch stays for the merge request.
    pub async fn remove(&self) -> Result<(), WorkerError> {
        let target = self.path.to_string_lossy().into_owned();
        git(&self.repo, &["worktree", "remove", "--force", &target]).await?;
        Ok(())
    }
}

/// Builds the commit subject from the spec: `feat(REQ-001, REQ-002): <summary>`.
pub fn commit_message(requirements: &[(String, String)]) -> String {
    let ids: Vec<&str> = requirements.iter().map(|(id, _)| id.as_str()).collect();
    let scope = if ids.len() > 4 {
        format!("{}, +{}", ids[..4].join(", "), ids.len() - 4)
    } else {
        ids.join(", ")
    };
    let mut summary = requirements
        .first()
        .map(|(_, t)| t.to_lowercase())
        .unwrap_or_else(|| "implement spec".into());
    if requirements.len() > 1 {
        summary.push_str(&format!(" and {} more", requirements.len() - 1));
    }
    let mut subject = format!("feat({scope}): {summary}");
    if subject.chars().count() > 72 {
        subject = subject.chars().take(69).collect::<String>() + "...";
    }
    let body: String = requirements
        .iter()
        .map(|(id, t)| format!("- {id}: {t}\n"))
        .collect();
    format!("{subject}\n\n{body}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slugs_and_messages() {
        assert_eq!(
            slug("Submit Leave Request (v2)!"),
            "submit-leave-request-v2"
        );
        assert_eq!(slug("ছুটি"), "change");
        let m = commit_message(&[
            ("REQ-001".into(), "Submit leave request".into()),
            ("REQ-002".into(), "Manager decision".into()),
        ]);
        assert!(m.starts_with("feat(REQ-001, REQ-002): submit leave request and 1 more\n\n- REQ-001: Submit leave request\n"));
        let many: Vec<(String, String)> = (1..=6)
            .map(|i| (format!("REQ-00{i}"), "x".into()))
            .collect();
        assert!(commit_message(&many)
            .starts_with("feat(REQ-001, REQ-002, REQ-003, REQ-004, +2): x and 5 more"));
    }
}
