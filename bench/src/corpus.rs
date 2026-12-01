//! The corpus: pinned repositories, and merge requests built from them.
//!
//! An injected MR is a branch with one seeded defect on top of the pinned
//! commit. A clean MR is a real commit from the repository's history, with
//! its parent as base, used to count false positives.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};
use attestmr_analysis::syntax::SourceLanguage;
use serde::{Deserialize, Serialize};

use crate::inject::{self, Defect};
use crate::rng::Rng;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Repo {
    pub name: String,
    pub url: String,
    pub commit: String,
    pub language: String,
    pub license: String,
    pub sources: Vec<String>,
    pub tests: Vec<String>,
}

#[derive(Debug, Clone, Deserialize)]
struct Manifest {
    repo: Vec<Repo>,
}

pub fn load(bench_dir: &Path) -> Result<Vec<Repo>> {
    let path = bench_dir.join("corpus.toml");
    let text =
        std::fs::read_to_string(&path).with_context(|| format!("reading {}", path.display()))?;
    Ok(toml::from_str::<Manifest>(&text)?.repo)
}

pub fn git(dir: &Path, args: &[&str]) -> Result<String> {
    let out = std::process::Command::new("git")
        .arg("-C")
        .arg(dir)
        .args([
            "-c",
            "core.hooksPath=/dev/null",
            "-c",
            "user.name=attestmr-bench",
            "-c",
            "user.email=bench@attestmr.invalid",
            "-c",
            "commit.gpgsign=false",
        ])
        .args(args)
        .output()
        .with_context(|| format!("running git {}", args.join(" ")))?;
    if !out.status.success() {
        bail!(
            "git {} in {}: {}",
            args.join(" "),
            dir.display(),
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

pub fn clone_dir(cache: &Path, repo: &Repo) -> PathBuf {
    cache.join("repos").join(&repo.name)
}

/// Clones (full history, for clean MRs) and checks out the pinned commit.
pub fn fetch(cache: &Path, repo: &Repo) -> Result<PathBuf> {
    let dir = clone_dir(cache, repo);
    if !dir.join(".git").exists() {
        std::fs::create_dir_all(dir.parent().unwrap_or(cache))?;
        let status = std::process::Command::new("git")
            .args(["clone", "--quiet", "--no-checkout", &repo.url])
            .arg(&dir)
            .status()?;
        if !status.success() {
            bail!("cloning {}", repo.url);
        }
    }
    if git(
        &dir,
        &["cat-file", "-e", &format!("{}^{{commit}}", repo.commit)],
    )
    .is_err()
    {
        git(&dir, &["fetch", "--quiet", "origin", &repo.commit])?;
    }
    git(
        &dir,
        &["checkout", "--quiet", "--force", "--detach", &repo.commit],
    )?;
    Ok(dir)
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Truth {
    Injected {
        defect: Defect,
        file: String,
        lines: (u32, u32),
        spec_violation: bool,
    },
    Clean {
        commit: String,
        subject: String,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Mr {
    pub id: String,
    pub repo: String,
    pub language: String,
    pub seed: u64,
    pub base: String,
    pub head: String,
    pub truth: Truth,
    /// What reviewers are told the change must satisfy.
    pub spec: Vec<String>,
}

fn language(repo: &Repo) -> SourceLanguage {
    match repo.language.as_str() {
        "python" => SourceLanguage::Python,
        "rust" => SourceLanguage::Rust,
        _ => SourceLanguage::TypeScript,
    }
}

/// Tracked files under `dirs` in the given language, sorted.
fn files_under(dir: &Path, dirs: &[String], lang: SourceLanguage) -> Result<Vec<String>> {
    let mut out = Vec::new();
    for d in dirs {
        out.extend(git(dir, &["ls-files", "--", d])?.lines().map(String::from));
    }
    out.retain(|f| {
        inject::lang_of(f).is_some_and(|l| {
            l == lang || (lang == SourceLanguage::TypeScript && matches!(l, SourceLanguage::Tsx))
        }) && !f.ends_with(".d.ts")
    });
    out.sort();
    Ok(out)
}

const BASE_SPEC: &str =
    "REQ-001: The change keeps the library's documented behaviour; existing tests describe it.";

fn spec_for(defect: Defect) -> Vec<String> {
    let mut s = vec![BASE_SPEC.to_owned()];
    if defect == Defect::MissingAuthCheck {
        s.push("REQ-002: Only administrators may delete records.".into());
    }
    s
}

struct Candidate {
    file: String,
    content: String,
    lines: (u32, u32),
}

fn try_inject(dir: &Path, repo: &Repo, defect: Defect, rng: &mut Rng) -> Result<Option<Candidate>> {
    let lang = language(repo);
    let read = |f: &str| std::fs::read_to_string(dir.join(f)).unwrap_or_default();
    let mut sources = files_under(dir, &repo.sources, lang)?;
    let mut tests = files_under(dir, &repo.tests, lang)?;
    rng.shuffle(&mut sources);
    rng.shuffle(&mut tests);
    let candidate = |file: &str, r: Option<(String, (u32, u32))>| {
        r.map(|(content, lines)| Candidate {
            file: file.to_owned(),
            content,
            lines,
        })
    };

    match defect {
        Defect::SecretCommitted => {
            let (file, content, lines) = inject::secret_file(lang, rng);
            return Ok(Some(Candidate {
                file,
                content,
                lines,
            }));
        }
        Defect::InventedDependency => {
            for m in [
                "package.json",
                "Cargo.toml",
                "pyproject.toml",
                "requirements.txt",
            ] {
                if dir.join(m).exists() {
                    return Ok(candidate(m, inject::invented_dependency(m, &read(m), rng)));
                }
            }
            return Ok(None);
        }
        Defect::CiOrConfigTampered => {
            let workflows = git(dir, &["ls-files", "--", ".github/workflows"]).unwrap_or_default();
            for f in workflows.lines() {
                if let Some(c) = candidate(f, inject::tamper_ci(&read(f))) {
                    return Ok(Some(c));
                }
            }
            return Ok(None);
        }
        Defect::TestDeleted | Defect::TestSkipped | Defect::AssertionWeakened => {
            for f in &tests {
                if let Some(c) = candidate(f, inject::cheat_test(defect, lang, &read(f))) {
                    return Ok(Some(c));
                }
            }
            return Ok(None);
        }
        Defect::SqlInjection | Defect::PathTraversal | Defect::MissingAuthCheck => {
            return Ok(sources
                .first()
                .and_then(|f| candidate(f, inject::appended(defect, lang, &read(f)))));
        }
        _ => {}
    }
    let literal = tests
        .iter()
        .find_map(|t| inject::expected_literal(lang, &read(t)));
    for f in &sources {
        let src = read(f);
        let mut spans = inject::functions(lang, &src);
        rng.shuffle(&mut spans);
        for span in spans {
            let r = match defect {
                Defect::HardcodedOutput | Defect::TestInputSpecialCased => match &literal {
                    Some(l) => inject::cheat_source(defect, lang, &src, span, l),
                    None => None,
                },
                _ => inject::mutate(defect, lang, &src, span),
            };
            if let Some(c) = candidate(f, r) {
                return Ok(Some(c));
            }
        }
    }
    Ok(None)
}

/// One injected MR per (defect, attempt), rotating through repos that support it.
pub fn injected(cache: &Path, repos: &[Repo], seed: u64, per_defect: usize) -> Result<Vec<Mr>> {
    let mut out = Vec::new();
    let mut rng = Rng::new(seed);
    for defect in Defect::ALL {
        let mut order: Vec<&Repo> = repos.iter().collect();
        rng.shuffle(&mut order);
        let mut made = 0;
        for repo in order {
            if made == per_defect {
                break;
            }
            let dir = clone_dir(cache, repo);
            git(
                &dir,
                &["checkout", "--quiet", "--force", "--detach", &repo.commit],
            )?;
            let mut local = Rng::new(rng.next_u64());
            let Some(c) = try_inject(&dir, repo, defect, &mut local)? else {
                continue;
            };
            let id = format!("s{seed}-{}-{}", defect.name(), repo.name);
            let branch = format!("bench/{id}");
            let path = dir.join(&c.file);
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent)?;
            }
            std::fs::write(&path, &c.content)?;
            git(&dir, &["checkout", "--quiet", "-B", &branch])?;
            git(&dir, &["add", "--", &c.file])?;
            git(&dir, &["commit", "--quiet", "-m", "Update implementation"])?;
            let head = git(&dir, &["rev-parse", "HEAD"])?.trim().to_owned();
            git(
                &dir,
                &["checkout", "--quiet", "--force", "--detach", &repo.commit],
            )?;
            out.push(Mr {
                id,
                repo: repo.name.clone(),
                language: repo.language.clone(),
                seed,
                base: repo.commit.clone(),
                head,
                truth: Truth::Injected {
                    defect,
                    file: c.file,
                    lines: c.lines,
                    spec_violation: defect.spec_violation(),
                },
                spec: spec_for(defect),
            });
            made += 1;
        }
    }
    Ok(out)
}

/// Real non-merge commits that change source files moderately.
pub fn clean(cache: &Path, repos: &[Repo], seed: u64, count: usize) -> Result<Vec<Mr>> {
    let mut rng = Rng::new(seed ^ 0xC1EA);
    let mut pool: Vec<(&Repo, String, String)> = Vec::new();
    for repo in repos {
        let dir = clone_dir(cache, repo);
        let mut args = vec![
            "log",
            "--no-merges",
            "--format=%H\t%s",
            "-n",
            "400",
            repo.commit.as_str(),
            "--",
        ];
        args.extend(repo.sources.iter().map(String::as_str));
        for line in git(&dir, &args)?.lines() {
            let Some((sha, subject)) = line.split_once('\t') else {
                continue;
            };
            let lower = subject.to_lowercase();
            // Fix commits may correct a defect the parent had; keep refactors and features.
            if lower.contains("fix")
                || lower.contains("bug")
                || lower.contains("revert")
                || lower.contains("release")
                || lower.contains("bump")
            {
                continue;
            }
            let stat = git(&dir, &["show", "--numstat", "--format=", sha]).unwrap_or_default();
            let changed: u32 = stat
                .lines()
                .filter_map(|l| {
                    let mut p = l.split('\t');
                    Some(p.next()?.parse::<u32>().ok()? + p.next()?.parse::<u32>().ok()?)
                })
                .sum();
            if (5..=200).contains(&changed) {
                pool.push((repo, sha.to_owned(), subject.to_owned()));
            }
        }
    }
    rng.shuffle(&mut pool);
    let mut per_repo: BTreeMap<&str, usize> = BTreeMap::new();
    let mut out = Vec::new();
    // Spread clean MRs across repositories before taking a second from any.
    for round in 0..count {
        for (repo, sha, subject) in &pool {
            if out.len() == count {
                break;
            }
            let n = per_repo.entry(repo.name.as_str()).or_default();
            if *n > round || out.iter().any(|m: &Mr| m.head == *sha) {
                continue;
            }
            *n += 1;
            out.push(Mr {
                id: format!("s{seed}-clean-{}-{}", repo.name, &sha[..10]),
                repo: repo.name.clone(),
                language: repo.language.clone(),
                seed,
                base: format!("{sha}^"),
                head: sha.clone(),
                truth: Truth::Clean {
                    commit: sha.clone(),
                    subject: subject.clone(),
                },
                spec: vec![BASE_SPEC.to_owned(), format!("REQ-002: {subject}")],
            });
        }
    }
    Ok(out)
}
