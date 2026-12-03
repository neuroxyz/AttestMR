//! The files an analysis of one change needs, found with `git grep` and
//! read in one `git cat-file --batch`, instead of reading the repository.
//! A change to a codebase of tens of thousands of files reads the changed
//! files plus the few hundred that mention them.

use std::collections::{BTreeMap, BTreeSet};
use std::io::{BufRead, BufReader, Read, Write};
use std::path::Path;
use std::process::{Command, Stdio};

use crate::cheating::FileVersions;

/// Largest single file read; bigger ones are data or generated.
const MAX_FILE: usize = 512 * 1024;
/// Patterns per `git grep` call, well under any argv limit.
/// Names searched for related tests, at most.
const MAX_NAMES: usize = 1500;
const CHUNK: usize = 200;

/// Paths at `rev` (matching `pathspecs`, all when empty) that contain any of
/// `patterns`: fixed strings, or regular expressions when `fixed` is false.
pub fn grep(
    repo: &Path,
    rev: &str,
    patterns: &[String],
    fixed: bool,
    word: bool,
    pathspecs: &[&str],
) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    for chunk in patterns.chunks(CHUNK) {
        if chunk.is_empty() {
            continue;
        }
        let mut cmd = Command::new("git");
        cmd.arg("-C")
            .arg(repo)
            .args(["grep", "-l", "-z", "-I", "--no-color"]);
        if fixed {
            cmd.arg("-F");
        } else {
            cmd.arg("-E");
        }
        if word {
            cmd.arg("-w");
        }
        for p in chunk {
            cmd.arg("-e").arg(p);
        }
        cmd.arg(rev).arg("--");
        cmd.args(pathspecs);
        // Exit 1 means no match.
        let Ok(o) = cmd.output() else {
            continue;
        };
        let prefix = format!("{rev}:");
        for p in String::from_utf8_lossy(&o.stdout).split('\0') {
            let p = p.strip_prefix(&prefix).unwrap_or(p);
            if !p.is_empty() {
                out.insert(p.to_owned());
            }
        }
    }
    out
}

/// For each of `names` (whole words), the paths at `rev` that contain it,
/// from one `git grep` per chunk of names.
pub fn files_per_name(
    repo: &Path,
    rev: &str,
    names: &[String],
) -> BTreeMap<String, BTreeSet<String>> {
    let mut out: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let prefix = format!("{rev}:");
    for chunk in names.chunks(CHUNK) {
        let mut cmd = Command::new("git");
        cmd.arg("-C")
            .arg(repo)
            .args(["grep", "-o", "-w", "-F", "-I", "--null", "--no-color"]);
        for n in chunk {
            cmd.arg("-e").arg(n);
        }
        cmd.arg(rev).arg("--");
        let Ok(o) = cmd.output() else {
            continue;
        };
        // `rev:path\0name\n` per match.
        for line in String::from_utf8_lossy(&o.stdout).lines() {
            let Some((path, name)) = line.split_once('\0') else {
                continue;
            };
            let path = path.strip_prefix(&prefix).unwrap_or(path);
            out.entry(name.to_owned())
                .or_default()
                .insert(path.to_owned());
        }
    }
    out
}

/// The contents of `paths` at `rev`, up to `max_bytes` in all, in one
/// process. Missing, binary and oversized files are left out.
pub fn read(repo: &Path, rev: &str, paths: &[String], max_bytes: usize) -> Vec<(String, String)> {
    let mut out = Vec::new();
    if paths.is_empty() {
        return out;
    }
    let Ok(mut child) = Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(["cat-file", "--batch"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
    else {
        return out;
    };
    let requests: String = paths.iter().map(|p| format!("{rev}:{p}\n")).collect();
    let writer = child.stdin.take().map(|mut stdin| {
        std::thread::spawn(move || {
            let _ = stdin.write_all(requests.as_bytes());
        })
    });
    let Some(stdout) = child.stdout.take() else {
        return out;
    };
    let mut reader = BufReader::new(stdout);
    let mut total = 0usize;
    for path in paths {
        let mut header = String::new();
        if reader.read_line(&mut header).unwrap_or(0) == 0 {
            break;
        }
        // `<sha> blob <size>`, or `<name> missing`.
        let mut parts = header.split_whitespace();
        let (Some(_), Some(kind), Some(size)) = (parts.next(), parts.next(), parts.next()) else {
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
        if kind != "blob" || size > MAX_FILE || total + size > max_bytes {
            continue;
        }
        let Ok(text) = String::from_utf8(body) else {
            continue;
        };
        total += size;
        out.push((path.clone(), text));
    }
    if let Some(w) = writer {
        let _ = w.join();
    }
    let _ = child.kill();
    let _ = child.wait();
    out
}

/// A name in the spellings other code may use for the same idea.
fn spellings(name: &str) -> Vec<String> {
    let mut words: Vec<String> = Vec::new();
    let mut cur = String::new();
    let mut prev_lower = false;
    for c in name.chars() {
        if c == '_' || c == '-' {
            if !cur.is_empty() {
                words.push(std::mem::take(&mut cur));
            }
            prev_lower = false;
            continue;
        }
        if c.is_uppercase() && prev_lower && !cur.is_empty() {
            words.push(std::mem::take(&mut cur));
        }
        prev_lower = c.is_lowercase() || c.is_ascii_digit();
        cur.extend(c.to_lowercase());
    }
    if !cur.is_empty() {
        words.push(cur);
    }
    if words.len() < 2 {
        return vec![name.to_owned()];
    }
    let cap = |w: &str| {
        let mut c = w.chars();
        c.next()
            .map(|f| f.to_uppercase().chain(c).collect::<String>())
            .unwrap_or_default()
    };
    let snake = words.join("_");
    let camel = words[0].clone() + &words[1..].iter().map(|w| cap(w)).collect::<String>();
    let pascal: String = words.iter().map(|w| cap(w)).collect();
    let mut v = vec![name.to_owned(), snake, camel, pascal];
    v.sort();
    v.dedup();
    v
}

/// Markers of files that map database entities and their repositories.
const ORM_MARKERS: &[&str] = &[
    "@Entity",
    "<entity-mappings",
    "JpaRepository<",
    "CrudRepository<",
    "PagingAndSortingRepository<",
    "ListCrudRepository<",
    "UseLazyLoadingProxies",
    "DbSet<",
    "$this->hasMany(",
    "$this->hasOne(",
    "$this->belongsTo(",
    "$this->belongsToMany(",
    "$this->morph",
    "relationship(",
];

/// Source files the review leads need for `files`: the changed ones, files
/// that use names the change removed, files defining a name a new function
/// shares, and the ORM mapping files.
pub fn blindspot_sources(
    repo: &Path,
    rev: &str,
    files: &[FileVersions],
    max_bytes: usize,
) -> Vec<(String, String)> {
    let mut paths: BTreeSet<String> = files
        .iter()
        .filter(|f| f.head.is_some() && crate::blindspots::is_source(&f.path))
        .map(|f| f.path.clone())
        .collect();
    let (removed, added) = crate::blindspots::removed_and_added_names(files);
    paths.extend(grep(repo, rev, &removed, true, true, &[]));
    let variants: Vec<String> = added.iter().flat_map(|n| spellings(n)).collect();
    paths.extend(grep(repo, rev, &variants, true, true, &[]));
    let markers: Vec<String> = ORM_MARKERS.iter().map(|m| (*m).to_owned()).collect();
    paths.extend(grep(
        repo,
        rev,
        &markers,
        true,
        false,
        &["*.java", "*.kt", "*.cs", "*.php", "*.py", "*orm.xml"],
    ));
    let paths: Vec<String> = paths
        .into_iter()
        .filter(|p| crate::blindspots::is_source(p) || p.ends_with("orm.xml"))
        .filter(|p| crate::generated::skipped(p, None, None).is_none())
        .collect();
    read(repo, rev, &paths, max_bytes)
}

/// Literals on the changed lines of source files: what a hard-coded answer
/// would copy from a test.
fn changed_literals(files: &[FileVersions]) -> Vec<String> {
    let mut out = BTreeSet::new();
    for f in files {
        let Some(head) = &f.head else { continue };
        let base: BTreeSet<&str> = f.base.as_deref().unwrap_or("").lines().collect();
        for line in head.lines().filter(|l| !base.contains(l)) {
            for q in line.split(['"', '\'']).skip(1).step_by(2) {
                if q.len() >= 3 && q.len() <= 200 {
                    out.insert(q.to_owned());
                }
            }
            for tok in line.split(|c: char| !(c.is_ascii_alphanumeric() || c == '.')) {
                if tok.len() >= 3 && tok.chars().all(|c| c.is_ascii_digit() || c == '.') {
                    out.insert(tok.to_owned());
                }
            }
        }
    }
    out.into_iter().take(2000).collect()
}

/// Test files read as context for one change, nearest first.
const MAX_TESTS: usize = 300;

const GENERIC_STEMS: &[&str] = &[
    "utils",
    "util",
    "helpers",
    "helper",
    "models",
    "model",
    "views",
    "view",
    "types",
    "index",
    "main",
    "base",
    "common",
    "core",
    "tasks",
    "schema",
    "mutations",
    "queries",
    "serializers",
    "admin",
    "apps",
    "urls",
    "constants",
    "config",
    "settings",
    "__init__",
    "tests",
    "test",
    "conftest",
    "fixtures",
    "factories",
    "service",
    "services",
    "lib",
    "mod",
    "error",
    "errors",
];

/// Head files the cheating detector reads for `files`: the changed files,
/// the tests that mention the changed modules or their functions, and the
/// files that contain a literal from the changed lines.
pub fn cheat_sources(
    repo: &Path,
    rev: &str,
    files: &[FileVersions],
    max_bytes: usize,
) -> Vec<(String, String)> {
    // How tests refer to the changed modules: by their last two path parts
    // (`filters.product`, `filters/product`), which a bare `product` would
    // not narrow down, and by the functions defined on changed lines.
    let mut names: BTreeSet<String> = BTreeSet::new();
    for f in files {
        let no_ext = f.path.rsplit_once('.').map_or(f.path.as_str(), |(p, _)| p);
        let parts: Vec<&str> = no_ext.split('/').collect();
        if let [.., dir, stem] = parts.as_slice() {
            if !GENERIC_STEMS.contains(stem) {
                names.insert(format!("{dir}.{stem}"));
                names.insert(format!("{dir}/{stem}"));
            }
        } else if let Some(stem) = parts
            .last()
            .filter(|s| s.len() >= 4 && !GENERIC_STEMS.contains(*s))
        {
            names.insert((*stem).to_owned());
        }
    }
    // Module keys first; in a change of thousands of files the names on
    // changed lines would otherwise mean dozens of passes over the repository.
    let mut names: Vec<String> = names.into_iter().collect();
    let keys: BTreeSet<String> = names.iter().cloned().collect();
    names.extend(
        crate::blindspots::names_on_changed_lines(files)
            .into_iter()
            .filter(|n| !keys.contains(n)),
    );
    names.truncate(MAX_NAMES);
    let mut paths: BTreeSet<String> = files
        .iter()
        .filter(|f| f.head.is_some())
        .map(|f| f.path.clone())
        .collect();
    // The nearest tests first, by the folder they share with a changed file.
    let shared = |p: &str| -> usize {
        files
            .iter()
            .map(|f| {
                p.split('/')
                    .zip(f.path.split('/'))
                    .take_while(|(a, b)| a == b)
                    .count()
            })
            .max()
            .unwrap_or(0)
    };
    let mut tests: Vec<(usize, String)> = grep(repo, rev, &names, true, false, &[])
        .into_iter()
        .filter(|p| crate::cheating::is_test_file(p))
        .map(|p| (shared(&p), p))
        .collect();
    tests.sort_by_key(|(s, _)| std::cmp::Reverse(*s));
    paths.extend(tests.into_iter().take(MAX_TESTS).map(|(_, p)| p));
    paths.extend(grep(repo, rev, &changed_literals(files), true, false, &[]));
    let paths: Vec<String> = paths
        .into_iter()
        .filter(|p| crate::syntax::language_for_path(Path::new(p)).is_some())
        .filter(|p| crate::generated::skipped(p, None, None).is_none())
        .collect();
    read(repo, rev, &paths, max_bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn git(dir: &Path, args: &[&str]) {
        let ok = Command::new("git")
            .current_dir(dir)
            .args([
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@e",
                "-c",
                "commit.gpgsign=false",
            ])
            .args(args)
            .status()
            .is_ok_and(|s| s.success());
        assert!(ok, "git {args:?}");
    }

    #[test]
    fn spellings_cover_the_usual_naming_styles() {
        assert_eq!(
            spellings("formatCurrency"),
            ["FormatCurrency", "formatCurrency", "format_currency"]
        );
        assert_eq!(spellings("render"), ["render"]);
    }

    #[test]
    fn only_the_files_a_change_needs_are_read() {
        let d = tempfile::tempdir().unwrap();
        let r = d.path();
        git(r, &["init", "-q", "-b", "main"]);
        std::fs::create_dir_all(r.join("billing")).unwrap();
        std::fs::create_dir_all(r.join("unrelated")).unwrap();
        std::fs::write(
            r.join("billing/tax.py"),
            "def compute_tax(a):\n    return a\n",
        )
        .unwrap();
        std::fs::write(
            r.join("billing/invoice.py"),
            "from billing.tax import compute_tax\n",
        )
        .unwrap();
        std::fs::write(
            r.join("billing/money.py"),
            "def format_currency(n):\n    return n\n",
        )
        .unwrap();
        for i in 0..50 {
            std::fs::write(
                r.join(format!("unrelated/m{i}.py")),
                format!("def f{i}():\n    return {i}\n"),
            )
            .unwrap();
        }
        git(r, &["add", "-A"]);
        git(r, &["commit", "-qm", "base"]);
        let files = vec![FileVersions {
            path: "billing/tax.py".into(),
            base: Some("def compute_tax(a):\n    return a\n".into()),
            head: Some(
                "def compute_vat(a):\n    return a\n\ndef formatCurrency(n):\n    return n\n"
                    .into(),
            ),
        }];
        let read: Vec<String> = blindspot_sources(r, "HEAD", &files, 1 << 20)
            .into_iter()
            .map(|(p, _)| p)
            .collect();
        assert!(read.contains(&"billing/invoice.py".to_owned()), "{read:?}");
        assert!(read.contains(&"billing/money.py".to_owned()), "{read:?}");
        assert!(
            !read.iter().any(|p| p.starts_with("unrelated/")),
            "{read:?}"
        );
        let all = super::read(
            r,
            "HEAD",
            &[
                "billing/tax.py".into(),
                "missing.py".into(),
                "billing/invoice.py".into(),
            ],
            1 << 20,
        );
        let names: Vec<&str> = all.iter().map(|(p, _)| p.as_str()).collect();
        assert_eq!(names, ["billing/tax.py", "billing/invoice.py"]);
    }
}
