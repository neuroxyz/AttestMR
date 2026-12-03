//! What changed between the base and the work branch, from `git diff`.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use serde::{Deserialize, Serialize};

#[derive(Debug, thiserror::Error)]
pub enum DiffError {
    #[error("git {0} failed: {1}")]
    Git(String, String),
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
}

/// Added or modified lines in the head version, per file (1-based line numbers).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChangedLines {
    pub files: BTreeMap<String, BTreeSet<u32>>,
    /// Files removed in head.
    pub deleted: BTreeSet<String>,
    /// Where lines were removed without replacement: the head lines on
    /// either side of the gap. Not in `files`, which holds only lines that
    /// exist in head.
    #[serde(default)]
    pub removed_at: BTreeMap<String, BTreeSet<u32>>,
}

impl ChangedLines {
    pub fn total(&self) -> usize {
        self.files.values().map(BTreeSet::len).sum()
    }

    /// Head lines a change touched: added or modified, or next to a removal.
    /// A function whose body only lost lines has still changed.
    pub fn touched(&self) -> BTreeMap<String, BTreeSet<u32>> {
        let mut out = self.files.clone();
        for (f, lines) in &self.removed_at {
            out.entry(f.clone()).or_default().extend(lines);
        }
        out
    }
}

pub(crate) fn git(repo: &Path, args: &[&str]) -> Result<String, DiffError> {
    let out = std::process::Command::new("git")
        .arg("-C")
        .arg(repo)
        .args([
            "-c",
            "core.hooksPath=/dev/null",
            "-c",
            "core.fsmonitor=false",
            "-c",
            "core.quotePath=false",
        ])
        .args(args)
        .stdin(std::process::Stdio::null())
        .output()?;
    if !out.status.success() {
        return Err(DiffError::Git(
            args.first().copied().unwrap_or("").to_owned(),
            String::from_utf8_lossy(&out.stderr).trim().to_owned(),
        ));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// Lines added or changed on `head` since it forked from `base`.
pub fn changed_lines(repo: &Path, base: &str, head: &str) -> Result<ChangedLines, DiffError> {
    let range = format!("{base}...{head}");
    let text = git(
        repo,
        &[
            "diff",
            "--unified=0",
            "--no-color",
            "--no-ext-diff",
            "--no-renames",
            &range,
        ],
    )?;
    Ok(parse_unified(&text))
}

pub fn parse_unified(text: &str) -> ChangedLines {
    let mut out = ChangedLines::default();
    let mut current: Option<String> = None;
    let mut old_path: Option<String> = None;
    for line in text.lines() {
        if let Some(p) = line.strip_prefix("--- ") {
            old_path = p.strip_prefix("a/").map(String::from);
        } else if let Some(p) = line.strip_prefix("+++ ") {
            current = p.strip_prefix("b/").map(String::from);
            if current.is_none() {
                if let Some(old) = old_path.take() {
                    out.deleted.insert(old);
                }
            }
        } else if let (Some(rest), Some(file)) = (line.strip_prefix("@@ "), current.as_ref()) {
            // @@ -a,b +c,d @@ : lines c .. c+d-1 are new in head.
            let Some(plus) = rest.split_whitespace().find(|t| t.starts_with('+')) else {
                continue;
            };
            let mut parts = plus[1..].split(',');
            let start: u32 = parts.next().and_then(|s| s.parse().ok()).unwrap_or(0);
            let count: u32 = parts.next().and_then(|s| s.parse().ok()).unwrap_or(1);
            if count == 0 {
                // A pure removal after head line `start`.
                out.removed_at
                    .entry(file.clone())
                    .or_default()
                    .extend([start.max(1), start + 1]);
                continue;
            }
            let set = out.files.entry(file.clone()).or_default();
            for l in start..start.saturating_add(count) {
                set.insert(l);
            }
        }
    }
    out.files.retain(|_, s| !s.is_empty());
    out
}

/// The unified diff of `head` since it forked from `base`, as `git diff` prints it.
pub fn raw_diff(repo: &Path, base: &str, head: &str) -> Result<String, DiffError> {
    git(
        repo,
        &[
            "diff",
            "--no-color",
            "--no-ext-diff",
            "--no-renames",
            &format!("{base}...{head}"),
        ],
    )
}

/// Content of `path` at `rev`, or `None` if it does not exist there.
/// Several files at revisions in one `git cat-file --batch`, decoded like
/// [`file_at`]; a path missing at its revision is left out.
fn files_at(
    repo: &Path,
    wanted: &[(String, String)],
) -> std::collections::HashMap<(String, String), String> {
    use std::io::{BufRead, Read, Write};
    let mut out = std::collections::HashMap::new();
    if wanted.is_empty() {
        return out;
    }
    let Ok(mut child) = std::process::Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(["cat-file", "--batch"])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()
    else {
        return out;
    };
    let requests: String = wanted
        .iter()
        .map(|(rev, p)| format!("{rev}:{p}\n"))
        .collect();
    let writer = child.stdin.take().map(|mut stdin| {
        std::thread::spawn(move || {
            let _ = stdin.write_all(requests.as_bytes());
        })
    });
    if let Some(stdout) = child.stdout.take() {
        let mut reader = std::io::BufReader::new(stdout);
        for key in wanted {
            let mut header = String::new();
            if reader.read_line(&mut header).unwrap_or(0) == 0 {
                break;
            }
            let mut parts = header.split_whitespace();
            let (Some(_), Some(kind), Some(size)) = (parts.next(), parts.next(), parts.next())
            else {
                continue;
            };
            let Ok(size) = size.parse::<usize>() else {
                continue;
            };
            let mut body = vec![0u8; size + 1];
            if reader.read_exact(&mut body).is_err() {
                break;
            }
            body.pop();
            if kind == "blob" {
                out.insert(key.clone(), String::from_utf8_lossy(&body).into_owned());
            }
        }
    }
    if let Some(w) = writer {
        let _ = w.join();
    }
    let _ = child.kill();
    let _ = child.wait();
    out
}

pub fn file_at(repo: &Path, rev: &str, path: &str) -> Option<String> {
    git(repo, &["show", &format!("{rev}:{path}")]).ok()
}

/// Paths changed between base and head, with their status letter (A, M, D).
pub fn changed_files(
    repo: &Path,
    base: &str,
    head: &str,
) -> Result<Vec<(char, String)>, DiffError> {
    let range = format!("{base}...{head}");
    let text = git(
        repo,
        &["diff", "--name-status", "--no-renames", "-z", &range],
    )?;
    let mut parts = text.split('\0').filter(|s| !s.is_empty());
    let mut out = Vec::new();
    while let (Some(status), Some(path)) = (parts.next(), parts.next()) {
        out.push((status.chars().next().unwrap_or('M'), path.to_owned()));
    }
    Ok(out)
}

/// Changed files with their content on both sides, following renames: a
/// moved file is compared with its old version, not treated as new.
pub fn file_versions(
    repo: &Path,
    base: &str,
    head: &str,
) -> Result<Vec<crate::cheating::FileVersions>, DiffError> {
    let range = format!("{base}...{head}");
    let text = git(
        repo,
        &["diff", "--name-status", "--find-renames", "-z", &range],
    )?;
    let merge_base = git(repo, &["merge-base", base, head])?.trim().to_owned();
    let mut parts = text.split('\0').filter(|s| !s.is_empty());
    // (status, old path, new path), then both sides read in one batch.
    let mut entries: Vec<(String, String, String)> = Vec::new();
    while let Some(status) = parts.next() {
        let renamed = status.starts_with('R') || status.starts_with('C');
        let Some(first) = parts.next() else { break };
        let (old, new) = if renamed {
            let Some(second) = parts.next() else { break };
            (first.to_owned(), second.to_owned())
        } else {
            (first.to_owned(), first.to_owned())
        };
        entries.push((status.to_owned(), old, new));
    }
    let mut wanted: Vec<(String, String)> = Vec::new();
    for (status, old, new) in &entries {
        if !status.starts_with('A') {
            wanted.push((merge_base.clone(), old.clone()));
        }
        if !status.starts_with('D') {
            wanted.push((head.to_owned(), new.clone()));
        }
    }
    let mut contents = files_at(repo, &wanted);
    Ok(entries
        .into_iter()
        .map(|(status, old, new)| crate::cheating::FileVersions {
            base: if status.starts_with('A') {
                None
            } else {
                contents.remove(&(merge_base.clone(), old))
            },
            head: if status.starts_with('D') {
                None
            } else {
                contents.remove(&(head.to_owned(), new.clone()))
            },
            path: new,
        })
        .collect())
}

/// Code files at a revision (path, content), for rules that need unchanged
/// files as context. Bounded so huge repositories stay cheap: files over
/// 256 KiB are skipped and reading stops at `max_bytes` in total.
pub fn code_files_at(
    repo: &Path,
    rev: &str,
    max_bytes: usize,
) -> Result<Vec<(String, String)>, DiffError> {
    let listed = git(repo, &["ls-tree", "-r", "--name-only", rev])?;
    let mut out = Vec::new();
    let mut total = 0;
    for path in listed.lines() {
        if crate::syntax::language_for_path(Path::new(path)).is_none() {
            continue;
        }
        let Some(content) = file_at(repo, rev, path) else {
            continue;
        };
        if content.len() > 256 * 1024 {
            continue;
        }
        total += content.len();
        if total > max_bytes {
            break;
        }
        out.push((path.to_owned(), content));
    }
    Ok(out)
}

/// Every source file at `rev`, in any language the blind-spot scan reads,
/// up to `max_bytes` in total.
pub fn source_files_at(
    repo: &Path,
    rev: &str,
    max_bytes: usize,
) -> Result<Vec<(String, String)>, DiffError> {
    let listed = git(repo, &["ls-tree", "-r", "--name-only", rev])?;
    let mut out = Vec::new();
    let mut total = 0;
    // orm.xml holds JPA mappings the lazy-loading leads need.
    for path in listed
        .lines()
        .filter(|p| crate::blindspots::is_source(p) || p.ends_with("orm.xml"))
    {
        let Some(content) = file_at(repo, rev, path) else {
            continue;
        };
        if content.len() > 256 * 1024 {
            continue;
        }
        total += content.len();
        if total > max_bytes {
            break;
        }
        out.push((path.to_owned(), content));
    }
    Ok(out)
}

/// Every path at `rev`.
pub fn paths_at(repo: &Path, rev: &str) -> Result<Vec<String>, DiffError> {
    Ok(git(repo, &["ls-tree", "-r", "--name-only", rev])?
        .lines()
        .map(String::from)
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_hunks() {
        let diff = "diff --git a/src/a.py b/src/a.py\n--- a/src/a.py\n+++ b/src/a.py\n@@ -3,0 +4,2 @@ def f():\n+    x = 1\n+    y = 2\n@@ -10 +12 @@\n-old\n+new\n\
                    diff --git a/old.py b/old.py\n--- a/old.py\n+++ /dev/null\n@@ -1,2 +0,0 @@\n-a\n-b\n\
                    diff --git a/new.py b/new.py\n--- /dev/null\n+++ b/new.py\n@@ -0,0 +1,3 @@\n+a\n+b\n+c\n";
        let c = parse_unified(diff);
        assert_eq!(c.files["src/a.py"], BTreeSet::from([4, 5, 12]));
        assert_eq!(c.files["new.py"], BTreeSet::from([1, 2, 3]));
        assert!(c.deleted.contains("old.py"));
        assert_eq!(c.total(), 6);
        assert!(c.removed_at.is_empty(), "replacements are not removals");
    }

    #[test]
    fn removals_mark_the_lines_around_the_gap() {
        let diff = "diff --git a/c.go b/c.go\n--- a/c.go\n+++ b/c.go\n@@ -4 +3,0 @@ func f() {\n-\tc.Seen++\n";
        let c = parse_unified(diff);
        assert!(c.files.is_empty(), "no line exists only in head");
        assert_eq!(c.removed_at["c.go"], BTreeSet::from([3, 4]));
        assert_eq!(c.touched()["c.go"], BTreeSet::from([3, 4]));
    }
}
