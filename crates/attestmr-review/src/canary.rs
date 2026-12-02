//! Canary bugs: now and then, plant a known defect in a copy of a real merge
//! request and see whether the reviewers catch it. Over time this gives an
//! honest, local number ("our reviewers catch 84% of planted bugs on this
//! code base") instead of a vendor claim.
//!
//! The defect lives only in a git commit object built with plumbing (no
//! branch, no checkout of the work tree) and in a scratch checkout that is
//! restored afterwards. Nothing about the canary is posted.

use std::path::Path;

use attestmr_analysis::diff::ChangedLines;
use attestmr_analysis::inject::{functions, lang_of, mutate, Defect};
use serde::{Deserialize, Serialize};

use crate::debate::TieredFinding;

pub const CANARY_EVENT: &str = "canary.result";

/// Defects a reviewer should be able to find from the diff alone.
pub const DEFECTS: &[Defect] = &[
    Defect::OffByOne,
    Defect::WrongBoundary,
    Defect::SwappedArguments,
    Defect::MissingNullCheck,
    Defect::WrongErrorHandling,
];

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Planted {
    pub defect: String,
    pub file: String,
    pub lines: (u32, u32),
    /// The file with the defect, for the scratch checkout.
    #[serde(skip)]
    pub mutated: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CanaryResult {
    pub defect: String,
    pub file: String,
    pub lines: (u32, u32),
    pub caught: bool,
    /// Tier of the finding that caught it (PROVEN, AGREED, ...).
    pub tier: Option<String>,
}

/// Whether this run gets a canary: a fixed fraction of runs, chosen by run id.
pub fn chosen(run_id: &str, rate: f64) -> bool {
    if rate <= 0.0 {
        return false;
    }
    let h = run_id.bytes().fold(0xcbf2_9ce4_8422_2325u64, |h, b| {
        (h ^ u64::from(b)).wrapping_mul(0x100_0000_01b3)
    });
    (h % 10_000) as f64 / 10_000.0 < rate
}

/// A defect planted in a changed function of the head checkout, if any fits.
pub fn plant(head_dir: &Path, changed: &ChangedLines, seed: u64) -> Option<Planted> {
    let mut rng = attestmr_analysis::rng::Rng::new(seed);
    let mut files: Vec<&String> = changed
        .files
        .keys()
        .filter(|f| lang_of(f).is_some() && !f.contains("test"))
        .collect();
    rng.shuffle(&mut files);
    let mut defects = DEFECTS.to_vec();
    rng.shuffle(&mut defects);
    for file in files {
        let lang = lang_of(file)?;
        let Ok(source) = std::fs::read_to_string(head_dir.join(file)) else {
            continue;
        };
        let lines = &changed.files[file];
        // Only functions the change touched: that is what the reviewers look at.
        let spans: Vec<(u32, u32)> = functions(lang, &source)
            .into_iter()
            .filter(|(s, e)| lines.iter().any(|l| (*s..=*e).contains(l)))
            .collect();
        for d in &defects {
            for span in &spans {
                if let Some((mutated, at)) = mutate(*d, lang, &source, *span) {
                    return Some(Planted {
                        defect: d.name(),
                        file: file.clone(),
                        lines: at,
                        mutated,
                    });
                }
            }
        }
    }
    None
}

fn git(repo: &Path, args: &[&str], index: Option<&Path>, stdin: Option<&str>) -> Option<String> {
    use std::io::Write;
    let mut cmd = std::process::Command::new("git");
    cmd.arg("-C").arg(repo).args(args);
    if let Some(i) = index {
        cmd.env("GIT_INDEX_FILE", i);
    }
    cmd.stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null());
    let mut child = cmd.spawn().ok()?;
    if let (Some(text), Some(mut s)) = (stdin, child.stdin.take()) {
        s.write_all(text.as_bytes()).ok()?;
    }
    let out = child.wait_with_output().ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).trim().to_owned())
}

/// A commit on top of `branch` with the planted file, made with plumbing:
/// no ref moves and no work tree changes.
pub fn canary_commit(repo: &Path, branch: &str, p: &Planted) -> Option<String> {
    let tmp = tempfile::tempdir().ok()?;
    let index = tmp.path().join("index");
    let blob = git(
        repo,
        &["hash-object", "-w", "--stdin"],
        None,
        Some(&p.mutated),
    )?;
    git(repo, &["read-tree", branch], Some(&index), None)?;
    git(
        repo,
        &[
            "update-index",
            "--cacheinfo",
            &format!("100644,{blob},{}", p.file),
        ],
        Some(&index),
        None,
    )?;
    let tree = git(repo, &["write-tree"], Some(&index), None)?;
    let parent = git(repo, &["rev-parse", branch], None, None)?;
    git(
        repo,
        &[
            "-c",
            "user.name=attestmr",
            "-c",
            "user.email=attestmr@localhost",
            "commit-tree",
            &tree,
            "-p",
            &parent,
            "-m",
            "attestmr canary",
        ],
        None,
        None,
    )
}

/// Whether a finding points at the planted lines (two lines of slack).
pub fn caught_by(p: &Planted, tiers: &[TieredFinding]) -> Option<String> {
    tiers.iter().find_map(|t| {
        t.members
            .iter()
            .any(|m| {
                let l = &m.finding.location;
                l.file == p.file && l.start_line <= p.lines.1 + 2 && l.end_line + 2 >= p.lines.0
            })
            .then(|| format!("{:?}", t.tier).to_uppercase())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn about_the_configured_share_of_runs() {
        let n = (0..10_000)
            .filter(|i| chosen(&format!("run-{i}"), 0.1))
            .count();
        assert!((800..1200).contains(&n), "{n}");
        assert!(!chosen("run-1", 0.0));
    }

    #[test]
    fn plants_in_a_changed_function_and_commits_without_moving_refs() {
        let d = tempfile::tempdir().unwrap();
        let r = d.path();
        let g = |args: &[&str]| {
            assert!(std::process::Command::new("git")
                .arg("-C")
                .arg(r)
                .args(args)
                .output()
                .unwrap()
                .status
                .success())
        };
        g(&["init", "-q", "-b", "main"]);
        std::fs::write(
            r.join("fees.py"),
            "def fee(days):\n    if days < 30:\n        return 0\n    return days - 1\n",
        )
        .unwrap();
        g(&["add", "-A"]);
        g(&[
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@example.com",
            "commit",
            "-qm",
            "c",
        ]);
        let changed = ChangedLines {
            files: [("fees.py".to_owned(), [2, 3, 4].into())].into(),
            deleted: Default::default(),
            removed_at: Default::default(),
        };
        let p = plant(r, &changed, 7).expect("a defect fits");
        assert_eq!(p.file, "fees.py");
        assert_ne!(
            p.mutated,
            std::fs::read_to_string(r.join("fees.py")).unwrap()
        );
        let before = std::process::Command::new("git")
            .arg("-C")
            .arg(r)
            .args(["rev-parse", "main"])
            .output()
            .unwrap()
            .stdout;
        let sha = canary_commit(r, "main", &p).expect("commit");
        let after = std::process::Command::new("git")
            .arg("-C")
            .arg(r)
            .args(["rev-parse", "main"])
            .output()
            .unwrap()
            .stdout;
        assert_eq!(before, after, "no ref moved");
        let shown = std::process::Command::new("git")
            .arg("-C")
            .arg(r)
            .args(["show", &format!("{sha}:fees.py")])
            .output()
            .unwrap()
            .stdout;
        assert_eq!(String::from_utf8_lossy(&shown), p.mutated);
    }
}
