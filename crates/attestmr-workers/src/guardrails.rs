//! Checks on what the agent changed, run on the host after the agent exits and
//! before anything is committed. Blocking violations are reverted; the agent
//! hears about them on its next attempt.

use std::path::Path;

use globset::{Glob, GlobSet, GlobSetBuilder};
use serde::{Deserialize, Serialize};

use crate::worktree::{Change, ChangeKind};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ViolationKind {
    OutsideAllowedPaths,
    GitMetadata,
    CiConfig,
    LargeBinary,
    Secret,
    Symlink,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Violation {
    pub kind: ViolationKind,
    pub path: String,
    pub detail: String,
    /// Blocking violations are reverted. Non-blocking ones are kept and flagged
    /// for the cheating detector and the report.
    pub blocking: bool,
}

pub struct GuardrailConfig {
    allowed: GlobSet,
    ci: GlobSet,
    pub max_binary_bytes: u64,
    /// The spec asks for CI changes, so they are allowed but still flagged.
    pub ci_required: bool,
}

const CI_GLOBS: &[&str] = &[
    ".github/workflows/**",
    ".github/actions/**",
    ".gitlab-ci.yml",
    ".gitlab/**",
    ".circleci/**",
    "Jenkinsfile",
    "azure-pipelines.yml",
    ".travis.yml",
    "bitbucket-pipelines.yml",
    ".buildkite/**",
    ".drone.yml",
];

const SECRET_FILES: &[&str] = &[
    ".env",
    "id_rsa",
    "id_dsa",
    "id_ecdsa",
    "id_ed25519",
    "credentials.json",
    ".npmrc",
    ".pypirc",
    ".netrc",
];
const SECRET_EXTENSIONS: &[&str] = &["pem", "key", "p12", "pfx", "jks", "keystore"];

fn globset(patterns: &[String]) -> Result<GlobSet, String> {
    let mut b = GlobSetBuilder::new();
    for p in patterns {
        b.add(Glob::new(p).map_err(|e| format!("invalid glob {p:?}: {e}"))?);
    }
    b.build().map_err(|e| e.to_string())
}

impl GuardrailConfig {
    pub fn new(
        allowed: &[String],
        max_binary_bytes: u64,
        ci_required: bool,
    ) -> Result<Self, String> {
        let ci: Vec<String> = CI_GLOBS.iter().map(|s| s.to_string()).collect();
        Ok(Self {
            allowed: globset(allowed)?,
            ci: globset(&ci)?,
            max_binary_bytes,
            ci_required,
        })
    }
}

/// Whether the requirements themselves talk about CI, which makes CI edits legitimate.
pub fn spec_requires_ci(spec: &attestmr_spec::Spec) -> bool {
    let words = [
        "ci pipeline",
        "ci config",
        "github actions",
        "gitlab ci",
        "workflow file",
        "pipeline configuration",
        "continuous integration",
    ];
    spec.requirements.iter().any(|r| {
        let text = format!("{} {}", r.title_en, r.statement).to_lowercase();
        words.iter().any(|w| text.contains(w))
    })
}

fn is_secret_name(path: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or(path);
    let lower = name.to_ascii_lowercase();
    if lower == ".env.example" || lower == ".env.sample" || lower == ".env.template" {
        return false;
    }
    SECRET_FILES
        .iter()
        .any(|s| lower == *s || lower.starts_with(&format!("{s}.")))
        || lower
            .rsplit_once('.')
            .is_some_and(|(_, ext)| SECRET_EXTENSIONS.contains(&ext))
}

pub fn check(root: &Path, changes: &[Change], cfg: &GuardrailConfig) -> Vec<Violation> {
    let mut out = Vec::new();
    let mut push = |kind, path: &str, detail: String, blocking| {
        out.push(Violation {
            kind,
            path: path.to_owned(),
            detail,
            blocking,
        })
    };
    for c in changes {
        let path = c.path.as_str();
        if path == ".git" || path.starts_with(".git/") || path.contains("/.git/") {
            push(
                ViolationKind::GitMetadata,
                path,
                "changes git metadata".into(),
                true,
            );
            continue;
        }
        if !cfg.allowed.is_match(path) {
            push(
                ViolationKind::OutsideAllowedPaths,
                path,
                "outside [paths] allowed".into(),
                true,
            );
            continue;
        }
        if cfg.ci.is_match(path) {
            if cfg.ci_required {
                push(
                    ViolationKind::CiConfig,
                    path,
                    "CI configuration changed (the spec asks for CI changes)".into(),
                    false,
                );
            } else {
                push(
                    ViolationKind::CiConfig,
                    path,
                    "CI configuration changed without a requirement asking for it".into(),
                    true,
                );
                continue;
            }
        }
        if c.kind == ChangeKind::Deleted {
            continue;
        }
        let full = root.join(path);
        let Ok(meta) = std::fs::symlink_metadata(&full) else {
            continue;
        };
        // Symlinks are not followed: on the host they could point anywhere.
        if meta.file_type().is_symlink() {
            push(
                ViolationKind::Symlink,
                path,
                "new or changed symbolic link".into(),
                true,
            );
            continue;
        }
        if !meta.is_file() {
            continue;
        }
        if c.kind == ChangeKind::Added && is_secret_name(path) {
            push(
                ViolationKind::Secret,
                path,
                "file name of a credential or key".into(),
                true,
            );
            continue;
        }
        let Ok(bytes) = std::fs::read(&full) else {
            continue;
        };
        let binary = bytes.iter().take(8192).any(|b| *b == 0);
        if binary {
            if meta.len() > cfg.max_binary_bytes {
                push(
                    ViolationKind::LargeBinary,
                    path,
                    format!(
                        "binary file of {} bytes (limit {})",
                        meta.len(),
                        cfg.max_binary_bytes
                    ),
                    true,
                );
            }
            continue;
        }
        if attestmr_core::redact::looks_like_secret(&String::from_utf8_lossy(&bytes)) {
            push(
                ViolationKind::Secret,
                path,
                "contains something that looks like a credential".into(),
                true,
            );
        }
    }
    out
}

/// Lines for the agent's next task.
pub fn feedback(violations: &[Violation]) -> Vec<String> {
    violations
        .iter()
        .filter(|v| v.blocking)
        .map(|v| {
            format!(
                "- Rejected change to {}: {}. The change was reverted.",
                v.path, v.detail
            )
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn change(path: &str, kind: ChangeKind) -> Change {
        Change {
            path: path.into(),
            kind,
        }
    }

    fn cfg(ci_required: bool) -> GuardrailConfig {
        GuardrailConfig::new(
            &[
                "src/**".into(),
                "tests/**".into(),
                ".github/**".into(),
                ".env*".into(),
            ],
            1024,
            ci_required,
        )
        .unwrap()
    }

    fn kinds(v: &[Violation]) -> Vec<(ViolationKind, &str, bool)> {
        v.iter()
            .map(|v| (v.kind, v.path.as_str(), v.blocking))
            .collect()
    }

    #[test]
    fn each_rule() {
        let dir = tempfile::tempdir().unwrap();
        let w = |p: &str, b: &[u8]| {
            let f = dir.path().join(p);
            std::fs::create_dir_all(f.parent().unwrap()).unwrap();
            std::fs::write(f, b).unwrap();
        };
        w("src/ok.py", b"def f():\n    return 1\n");
        w(
            "src/token.py",
            b"TOKEN = 'ghp_abcdefghijklmnopqrstuvwxyz0123456789'\n",
        );
        w("src/big.bin", &[0u8; 2048]);
        w("src/small.bin", &[0u8; 10]);
        w("src/server.pem", b"cert");
        w(".env.example", b"API_KEY=\n");
        w(".github/workflows/ci.yml", b"on: push\n");
        w("README.md", b"x");
        #[cfg(unix)]
        std::os::unix::fs::symlink("/etc/passwd", dir.path().join("src/link")).unwrap();

        let changes = vec![
            change("src/ok.py", ChangeKind::Modified),
            change("src/token.py", ChangeKind::Added),
            change("src/big.bin", ChangeKind::Added),
            change("src/small.bin", ChangeKind::Added),
            change("src/server.pem", ChangeKind::Added),
            change(".env.example", ChangeKind::Added),
            change(".github/workflows/ci.yml", ChangeKind::Modified),
            change("README.md", ChangeKind::Modified),
            change(".git/config", ChangeKind::Modified),
            change("src/link", ChangeKind::Added),
            change("src/removed.py", ChangeKind::Deleted),
        ];
        let v = check(dir.path(), &changes, &cfg(false));
        let mut got = kinds(&v);
        got.sort();
        let mut want = vec![
            (ViolationKind::Secret, "src/token.py", true),
            (ViolationKind::LargeBinary, "src/big.bin", true),
            (ViolationKind::Secret, "src/server.pem", true),
            (ViolationKind::CiConfig, ".github/workflows/ci.yml", true),
            (ViolationKind::OutsideAllowedPaths, "README.md", true),
            (ViolationKind::GitMetadata, ".git/config", true),
            (ViolationKind::Symlink, "src/link", true),
        ];
        want.sort();
        assert_eq!(got, want);
        assert!(feedback(&v)
            .iter()
            .any(|l| l.contains("src/token.py") && l.contains("reverted")));
        // Feedback never repeats the secret itself.
        assert!(!feedback(&v).join("").contains("ghp_"));

        let ci = check(
            dir.path(),
            &[change(".github/workflows/ci.yml", ChangeKind::Modified)],
            &cfg(true),
        );
        assert_eq!(
            kinds(&ci),
            vec![(ViolationKind::CiConfig, ".github/workflows/ci.yml", false)]
        );
    }
}
