//! Risk score for a change, 0-100, with the contribution of every factor shown.
//! Computed before review so it can decide how deep the review goes.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::Path;
use std::sync::LazyLock;

use globset::{Glob, GlobSet, GlobSetBuilder};
use regex::Regex;
use serde::{Deserialize, Serialize};

use crate::diff::{git, ChangedLines};
use crate::interface::definitions;
use crate::syntax::{language_for_path, SourceLanguage};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Factor {
    pub name: String,
    pub points: u32,
    pub max: u32,
    pub detail: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RiskReport {
    pub score: u32,
    pub factors: Vec<Factor>,
    pub changed_symbols: Vec<String>,
    pub sensitive_files: Vec<String>,
    pub owners: Vec<String>,
}

/// Inputs from earlier gates; zero when those steps did not run.
#[derive(Debug, Clone, Default)]
pub struct GateCounts {
    pub cheating_findings: usize,
    pub security_findings: usize,
}

// ---------- symbol graph ----------

/// Who calls whom, by name. Cached per commit because building it reads the whole repo.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SymbolGraph {
    /// symbol -> symbols whose bodies call it
    pub callers: BTreeMap<String, BTreeSet<String>>,
    /// symbol -> file of its definition
    pub defined_in: BTreeMap<String, String>,
    /// Names defined in several files (`new`, `run`): calls can't be attributed by name.
    pub ambiguous: BTreeSet<String>,
}

fn is_test_path(p: &str) -> bool {
    let name = p.rsplit('/').next().unwrap_or(p);
    p.split('/')
        .any(|c| matches!(c, "tests" | "test" | "__tests__"))
        || name.starts_with("test_")
        || name.contains(".test.")
        || name.contains(".spec.")
}

impl SymbolGraph {
    pub fn build(root: &Path) -> Self {
        let mut files: Vec<(String, SourceLanguage, String)> = Vec::new();
        for entry in ignore::WalkBuilder::new(root)
            .hidden(true)
            .build()
            .flatten()
        {
            let path = entry.path();
            let Some(lang) = language_for_path(path) else {
                continue;
            };
            if entry
                .metadata()
                .map(|m| m.len() > 512 * 1024)
                .unwrap_or(true)
            {
                continue;
            }
            let Ok(rel) = path.strip_prefix(root) else {
                continue;
            };
            let Ok(src) = std::fs::read_to_string(path) else {
                continue;
            };
            files.push((rel.to_string_lossy().replace('\\', "/"), lang, src));
        }
        let mut g = SymbolGraph::default();
        let mut spans: Vec<(String, String, u32, u32)> = Vec::new();
        let mut files_per_name: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        for (rel, lang, src) in &files {
            for (name, start, end) in definitions(*lang, src) {
                g.defined_in
                    .entry(name.clone())
                    .or_insert_with(|| rel.clone());
                files_per_name
                    .entry(name.clone())
                    .or_default()
                    .insert(rel.clone());
                spans.push((rel.clone(), name, start, end));
            }
        }
        g.ambiguous = files_per_name
            .into_iter()
            .filter(|(_, f)| f.len() > 2)
            .map(|(n, _)| n)
            .collect();
        let names: BTreeSet<&String> = g
            .defined_in
            .keys()
            .filter(|n| !g.ambiguous.contains(*n))
            .collect();
        for (rel, _, src) in &files {
            for (i, line) in src.lines().enumerate() {
                let ln = i as u32 + 1;
                // The innermost definition containing this line is the caller.
                let Some(caller) = spans
                    .iter()
                    .filter(|(f, _, s, e)| f == rel && *s <= ln && ln <= *e)
                    .min_by_key(|(_, _, s, e)| e - s)
                    .map(|(_, n, _, _)| n.clone())
                else {
                    continue;
                };
                for callee in names.iter().filter(|n| line.contains(&format!("{n}("))) {
                    if **callee != caller {
                        g.callers
                            .entry((*callee).clone())
                            .or_default()
                            .insert(caller.clone());
                    }
                }
            }
        }
        g
    }

    /// Loads the graph cached for `commit`, building and storing it if missing.
    pub fn cached(root: &Path, cache_dir: &Path, commit: &str) -> Self {
        let path = cache_dir.join(format!("symbols-{commit}.json"));
        if let Some(g) = std::fs::read(&path)
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
        {
            return g;
        }
        let g = Self::build(root);
        let _ = std::fs::create_dir_all(cache_dir);
        let _ = std::fs::write(&path, serde_json::to_vec(&g).unwrap_or_default());
        g
    }

    /// (direct callers, all transitive callers) of `symbol`.
    pub fn reach(&self, symbol: &str) -> (usize, usize) {
        let (direct, all) = self.reach_all(&[symbol.to_owned()]);
        (direct, all)
    }

    /// Direct and transitive callers of any of `symbols`, each caller counted once.
    pub fn reach_all(&self, symbols: &[String]) -> (usize, usize) {
        let direct: BTreeSet<&String> = symbols
            .iter()
            .flat_map(|s| self.callers.get(s).into_iter().flatten())
            .filter(|c| !symbols.contains(c))
            .collect();
        let mut seen: BTreeSet<&str> = BTreeSet::new();
        let mut queue: VecDeque<&str> = symbols.iter().map(String::as_str).collect();
        while let Some(s) = queue.pop_front() {
            for c in self.callers.get(s).into_iter().flatten() {
                if seen.insert(c.as_str()) {
                    queue.push_back(c);
                }
            }
        }
        for s in symbols {
            seen.remove(s.as_str());
        }
        (direct.len(), seen.len())
    }
}

static ROUTE: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(r#"@(app|router|bp|blueprint)\.(get|post|put|patch|delete|route)\(|\b(app|router)\.(get|post|put|patch|delete|use)\(\s*["'`/]|\.route\(\s*"/|#\[(get|post|put|patch|delete)\("#).ok()
});

static CRYPTO: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(r#"(?m)^\s*(import|from)\s+(hashlib|hmac|secrets|cryptography|Crypto|jwt|bcrypt|passlib|nacl)\b|require\(["'](crypto|bcrypt|jsonwebtoken|node-forge)["']\)|from\s+["'](crypto|node:crypto|bcrypt|jsonwebtoken|jose)["']|use\s+(ring|openssl|rustls|aes|sha2|hmac|argon2|bcrypt|jsonwebtoken)::"#).ok()
});

fn globset(patterns: &[String]) -> GlobSet {
    let mut b = GlobSetBuilder::new();
    for p in patterns {
        if let Ok(g) = Glob::new(p) {
            b.add(g);
        }
    }
    b.build().unwrap_or_else(|_| GlobSet::empty())
}

fn is_migration(path: &str) -> bool {
    path.ends_with(".sql")
        || path
            .split('/')
            .any(|c| matches!(c, "migrations" | "migrate" | "alembic" | "db_migrations"))
        || path.contains("schema.prisma")
}

/// Where forges look for CODEOWNERS, in order.
pub const CODEOWNERS_PATHS: [&str; 4] = [
    ".github/CODEOWNERS",
    "CODEOWNERS",
    "docs/CODEOWNERS",
    ".gitlab/CODEOWNERS",
];

/// CODEOWNERS entries: (pattern, owners). The last matching rule wins.
pub fn parse_codeowners(text: &str) -> Vec<(String, Vec<String>)> {
    text.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#') && !l.starts_with('['))
        .filter_map(|l| {
            let mut parts = l.split_whitespace();
            let pattern = parts.next()?.to_owned();
            Some((pattern, parts.map(String::from).collect()))
        })
        .collect()
}

/// CODEOWNERS of a checkout.
pub fn codeowners(root: &Path) -> Vec<(String, Vec<String>)> {
    CODEOWNERS_PATHS
        .iter()
        .find_map(|c| std::fs::read_to_string(root.join(c)).ok())
        .map(|t| parse_codeowners(&t))
        .unwrap_or_default()
}

pub fn owners_for(rules: &[(String, Vec<String>)], path: &str) -> Vec<String> {
    let matches = |pattern: &str| {
        // CODEOWNERS uses gitignore-style patterns: anchored with '/', directories match their contents.
        let p = pattern.trim_start_matches('/');
        let glob = if p.ends_with('/') {
            format!("{p}**")
        } else if pattern.starts_with('/') || p.contains('/') {
            p.to_owned()
        } else {
            format!("**/{p}")
        };
        let dir_glob = format!("{}/**", glob.trim_end_matches("/**"));
        [glob, dir_glob].iter().any(|g| {
            Glob::new(g)
                .map(|g| g.compile_matcher().is_match(path))
                .unwrap_or(false)
        })
    };
    rules
        .iter()
        .rev()
        .find(|(p, _)| matches(p))
        .map(|(_, o)| o.clone())
        .unwrap_or_default()
}

/// Share of commits touching `file` that look like bug fixes, and commits in the last 90 days.
fn history(repo: &Path, head: &str, file: &str) -> (usize, usize, usize) {
    let all = git(repo, &["log", "--format=%s", head, "--", file]).unwrap_or_default();
    let subjects: Vec<&str> = all.lines().collect();
    let fixes = subjects
        .iter()
        .filter(|s| {
            let l = s.to_ascii_lowercase();
            l.starts_with("fix")
                || l.contains("bug")
                || l.contains("hotfix")
                || l.contains("regression")
                || l.contains("inc-")
                || l.contains("incident")
        })
        .count();
    let recent = git(
        repo,
        &["log", "--format=%h", "--since=90.days", head, "--", file],
    )
    .map(|s| s.lines().count())
    .unwrap_or(0);
    (subjects.len(), fixes, recent)
}

fn scaled(value: f64, full_at: f64, max: u32) -> u32 {
    ((value / full_at).clamp(0.0, 1.0) * f64::from(max)).round() as u32
}

pub struct RiskInput<'a> {
    pub repo: &'a Path,
    /// Checkout of head, for reading sources.
    pub head_dir: &'a Path,
    pub head: &'a str,
    pub changed: &'a ChangedLines,
    pub changed_files: &'a [String],
    pub sensitive_globs: &'a [String],
    pub gates: GateCounts,
    pub cache_dir: Option<&'a Path>,
}

pub fn score(input: &RiskInput) -> RiskReport {
    let mut factors = Vec::new();
    let commit = git(input.repo, &["rev-parse", input.head])
        .map(|s| s.trim().to_owned())
        .unwrap_or_default();
    let graph = match input.cache_dir {
        Some(dir) if !commit.is_empty() => SymbolGraph::cached(input.head_dir, dir, &commit),
        _ => SymbolGraph::build(input.head_dir),
    };

    // Blast radius: public symbols whose definitions contain changed lines.
    let mut changed_symbols = Vec::new();
    let mut routes = 0;
    for (file, lines) in &input.changed.files {
        let Some(lang) = language_for_path(Path::new(file)) else {
            continue;
        };
        if is_test_path(file) {
            continue;
        }
        let Ok(src) = std::fs::read_to_string(input.head_dir.join(file)) else {
            continue;
        };
        let all: Vec<&str> = src.lines().collect();
        for (name, start, end) in definitions(lang, &src) {
            if lines.iter().any(|l| *l >= start && *l <= end) && !name.starts_with('_') {
                changed_symbols.push(name);
            }
        }
        routes += lines
            .iter()
            .filter(|l| {
                all.get(**l as usize - 1)
                    .is_some_and(|t| ROUTE.as_ref().is_some_and(|r| r.is_match(t)))
            })
            .count();
    }
    changed_symbols.sort();
    changed_symbols.dedup();
    let (direct, transitive) = graph.reach_all(&changed_symbols);
    let blast = scaled(transitive as f64, 30.0, 20) + if routes > 0 { 5 } else { 0 };
    factors.push(Factor {
        name: "blast_radius".into(),
        points: blast.min(25),
        max: 25,
        detail: format!("{} changed symbol(s); {direct} direct and {transitive} transitive caller(s); {routes} HTTP route line(s) changed", changed_symbols.len()),
    });

    // Sensitive paths: configured globs plus auto-detected crypto and migrations.
    let globs = globset(input.sensitive_globs);
    let mut sensitive = Vec::new();
    for f in input.changed_files {
        let source = std::fs::read_to_string(input.head_dir.join(f)).unwrap_or_default();
        let why = if globs.is_match(f) {
            Some("matches [paths] sensitive")
        } else if is_migration(f) {
            Some("database migration or schema")
        } else if CRYPTO.as_ref().is_some_and(|r| r.is_match(&source)) {
            Some("uses cryptography")
        } else {
            None
        };
        if let Some(why) = why {
            sensitive.push(format!("{f} ({why})"));
        }
    }
    factors.push(Factor {
        name: "sensitive_paths".into(),
        points: if sensitive.is_empty() {
            0
        } else {
            (15 + 5 * (sensitive.len() as u32 - 1)).min(25)
        },
        max: 25,
        detail: if sensitive.is_empty() {
            "none".into()
        } else {
            sensitive.join("; ")
        },
    });

    // History: bug-fix density and churn of the touched files.
    let (mut commits, mut fixes, mut recent) = (0, 0, 0);
    for f in input.changed_files {
        let (c, x, r) = history(input.repo, input.head, f);
        commits += c;
        fixes += x;
        recent += r;
    }
    let density = if commits == 0 {
        0.0
    } else {
        fixes as f64 / commits as f64
    };
    factors.push(Factor {
        name: "history".into(),
        points: (scaled(density, 0.5, 10) + scaled(recent as f64, 20.0, 5)).min(15),
        max: 15,
        detail: format!("{fixes} of {commits} past commits on these files were fixes; {recent} commit(s) in the last 90 days"),
    });

    // Change shape: size, spread, schema changes, new dependencies.
    let lines = input.changed.total();
    let modules: BTreeSet<&str> = input
        .changed_files
        .iter()
        .map(|f| f.split('/').next().unwrap_or(f))
        .collect();
    let schema = input.changed_files.iter().any(|f| is_migration(f));
    let deps = input.changed_files.iter().any(|f| {
        let n = f.rsplit('/').next().unwrap_or(f);
        matches!(
            n,
            "package.json"
                | "Cargo.toml"
                | "pyproject.toml"
                | "requirements.txt"
                | "package-lock.json"
                | "Cargo.lock"
                | "poetry.lock"
        )
    });
    factors.push(Factor {
        name: "change_shape".into(),
        points: (scaled(lines as f64, 400.0, 8)
            + scaled(modules.len() as f64, 5.0, 4)
            + if schema { 4 } else { 0 }
            + if deps { 4 } else { 0 })
        .min(20),
        max: 20,
        detail: format!(
            "{lines} changed line(s) across {} top-level module(s){}{}",
            modules.len(),
            if schema { "; schema change" } else { "" },
            if deps { "; dependency change" } else { "" }
        ),
    });

    // Earlier gates.
    let g = &input.gates;
    factors.push(Factor {
        name: "gate_findings".into(),
        points: (g.cheating_findings as u32 * 5 + g.security_findings as u32 * 3).min(15),
        max: 15,
        detail: format!(
            "{} cheating and {} security finding(s)",
            g.cheating_findings, g.security_findings
        ),
    });

    let rules = codeowners(input.head_dir);
    let mut owners: Vec<String> = input
        .changed_files
        .iter()
        .flat_map(|f| owners_for(&rules, f))
        .collect();
    owners.sort();
    owners.dedup();
    let score = factors.iter().map(|f| f.points).sum::<u32>().min(100);
    RiskReport {
        score,
        factors,
        changed_symbols,
        sensitive_files: sensitive,
        owners,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codeowners_last_match_wins() {
        let rules = vec![
            ("*".to_owned(), vec!["@team".to_owned()]),
            ("/src/payments/".to_owned(), vec!["@payments".to_owned()]),
            ("*.sql".to_owned(), vec!["@dba".to_owned()]),
        ];
        assert_eq!(
            owners_for(&rules, "src/payments/charge.py"),
            vec!["@payments"]
        );
        assert_eq!(owners_for(&rules, "db/001.sql"), vec!["@dba"]);
        assert_eq!(owners_for(&rules, "README.md"), vec!["@team"]);
    }
}
