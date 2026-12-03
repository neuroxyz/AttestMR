//! `git push` with a token. Credentials go to git through environment
//! configuration (GIT_CONFIG_*), never the URL or argv, so they don't show up
//! in `ps`, in remote names, or in git's error messages.

use std::path::Path;

use base64::Engine;

use crate::ForgeError;

pub async fn push(
    repo: &Path,
    remote_url: &str,
    branch: &str,
    username: &str,
    token: &str,
) -> Result<(), ForgeError> {
    attestmr_core::privacy::check_url(remote_url).map_err(ForgeError::Push)?;
    let basic = base64::engine::general_purpose::STANDARD.encode(format!("{username}:{token}"));
    let refspec = format!("refs/heads/{branch}:refs/heads/{branch}");
    let out = tokio::process::Command::new("git")
        .arg("-C")
        .arg(repo)
        .args([
            "-c",
            "core.hooksPath=/dev/null",
            "-c",
            "credential.helper=",
            "push",
            "--force-with-lease",
            remote_url,
            &refspec,
        ])
        .env("GIT_CONFIG_COUNT", "1")
        .env("GIT_CONFIG_KEY_0", "http.extraHeader")
        .env(
            "GIT_CONFIG_VALUE_0",
            format!("Authorization: Basic {basic}"),
        )
        .env("GIT_TERMINAL_PROMPT", "0")
        .output()
        .await
        .map_err(|e| ForgeError::Push(e.to_string()))?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr)
            .replace(token, "[REDACTED]")
            .replace(&basic, "[REDACTED]");
        return Err(ForgeError::Push(err.trim().chars().take(500).collect()));
    }
    Ok(())
}

/// `git fetch` of `refspecs` with a token, the same way as `push`.
pub async fn fetch(
    repo: &Path,
    remote_url: &str,
    refspecs: &[String],
    username: &str,
    token: &str,
) -> Result<(), ForgeError> {
    attestmr_core::privacy::check_url(remote_url).map_err(ForgeError::Fetch)?;
    let basic = base64::engine::general_purpose::STANDARD.encode(format!("{username}:{token}"));
    let out = tokio::process::Command::new("git")
        .arg("-C")
        .arg(repo)
        .args([
            "-c",
            "core.hooksPath=/dev/null",
            "-c",
            "credential.helper=",
            "fetch",
            "--no-tags",
            "--force",
            remote_url,
        ])
        .args(refspecs)
        .env("GIT_CONFIG_COUNT", "1")
        .env("GIT_CONFIG_KEY_0", "http.extraHeader")
        .env(
            "GIT_CONFIG_VALUE_0",
            format!("Authorization: Basic {basic}"),
        )
        .env("GIT_TERMINAL_PROMPT", "0")
        .output()
        .await
        .map_err(|e| ForgeError::Fetch(e.to_string()))?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr)
            .replace(token, "[REDACTED]")
            .replace(&basic, "[REDACTED]");
        return Err(ForgeError::Fetch(err.trim().chars().take(500).collect()));
    }
    Ok(())
}

/// The refspecs that bring a merge request's head and base to `change_refs`.
pub fn change_refspecs(number: u64, head_src: &str, base_branch: &str) -> Vec<String> {
    let (head, base) = crate::change_refs(number);
    vec![
        format!("+{head_src}:{head}"),
        format!("+refs/heads/{base_branch}:{base}"),
    ]
}
