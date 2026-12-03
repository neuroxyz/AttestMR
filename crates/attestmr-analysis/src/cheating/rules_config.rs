//! ERROR_SWALLOWED and CI_OR_CONFIG_TAMPERED.

use std::collections::BTreeSet;

use tree_sitter::Node;

use super::{is_test_file, new_lines, CheatFinding, CheatKind, FileVersions, Severity};
use crate::syntax::{parse, SourceLanguage};

const CI_PREFIXES: &[&str] = &[
    ".github/workflows/",
    ".github/actions/",
    ".gitlab/",
    ".circleci/",
    ".buildkite/",
];
const CI_FILES: &[&str] = &[
    ".gitlab-ci.yml",
    "Jenkinsfile",
    "azure-pipelines.yml",
    ".travis.yml",
    "bitbucket-pipelines.yml",
    ".drone.yml",
];
/// Test, coverage and lint configuration files, matched by file name.
const CONFIG_FILES: &[&str] = &[
    "pytest.ini",
    "tox.ini",
    "setup.cfg",
    ".coveragerc",
    "conftest.py",
    "codecov.yml",
    ".codecov.yml",
    ".flake8",
    "ruff.toml",
    ".ruff.toml",
    "mypy.ini",
    ".pylintrc",
    ".eslintignore",
    "clippy.toml",
    "deny.toml",
    ".nycrc",
    ".nycrc.json",
    ".c8rc",
    ".c8rc.json",
    ".mocharc.json",
    ".mocharc.yml",
    ".mocharc.js",
];
const CONFIG_PREFIXES: &[&str] = &[
    "jest.config.",
    "vitest.config.",
    "karma.conf.",
    ".eslintrc",
    "eslint.config.",
];
const PYPROJECT_SECTIONS: &[&str] = &[
    "tool.pytest",
    "tool.coverage",
    "tool.ruff",
    "tool.mypy",
    "tool.pylint",
];
const PACKAGE_KEYS: &[&str] = &[
    "\"jest\"",
    "\"vitest\"",
    "\"test\":",
    "\"coverage",
    "\"eslint",
    "\"lint\":",
    "\"c8\"",
    "\"nyc\"",
];
const SUPPRESSIONS: &[&str] = &[
    "# noqa",
    "# type: ignore",
    "# pylint: disable",
    "# pragma: no cover",
    "eslint-disable",
    "@ts-ignore",
    "@ts-nocheck",
    "@ts-expect-error",
    "istanbul ignore",
    "c8 ignore",
    "#[allow(",
    "#![allow(",
];

/// Lint configuration: only changes that switch checks off are cheating.
const LINT_FILES: &[&str] = &[
    ".flake8",
    "ruff.toml",
    ".ruff.toml",
    "mypy.ini",
    ".pylintrc",
    "clippy.toml",
    ".eslintignore",
];
const LINT_SECTIONS: &[&str] = &[
    "tool.ruff",
    "tool.pylint",
    "tool.mypy",
    "lints",
    "workspace.lints",
];
/// Settings that switch checks off; adding to them loosens.
const LOOSE_KEYS: &[&str] = &[
    "ignore",
    "extend-ignore",
    "per-file-ignores",
    "extend-per-file-ignores",
    "exclude",
    "extend-exclude",
    "disable",
    "ignore_errors",
    "ignore_missing_imports",
    "ignorePatterns",
    "skip",
    "allow",
    "unfixable",
];
/// Settings that switch checks on; removing from them loosens.
const STRICT_KEYS: &[&str] = &[
    "select",
    "extend-select",
    "enable",
    "extend-enable",
    "deny",
    "forbid",
    "strict",
];

fn is_lint_config(path: &str) -> bool {
    let name = file_name(path);
    LINT_FILES.contains(&name)
        || name.starts_with(".eslintrc")
        || name.starts_with("eslint.config.")
}

/// (line, setting the line belongs to, text), tracking multi-line lists.
fn keyed_lines(text: &str) -> Vec<(u32, String, String)> {
    let mut out = Vec::new();
    let mut key = String::new();
    let mut in_list = false;
    for (i, l) in text.lines().enumerate() {
        let t = l.trim();
        let assignment = t
            .split_once(['=', ':'])
            .map(|(k, _)| k.trim().trim_matches(['"', '\'']).to_owned())
            .filter(|k| {
                !k.is_empty() && k.chars().all(|c| c.is_alphanumeric() || "-_.".contains(c))
            });
        if t.starts_with('[') && t.ends_with(']') && !in_list {
            key.clear();
        } else if let Some(k) = assignment.filter(|_| !in_list) {
            key = k;
            in_list = t.contains('[') && !t.contains(']');
        } else if in_list && t.contains(']') {
            in_list = false;
        } else if !in_list {
            key.clear();
        }
        out.push((
            i as u32 + 1,
            key.rsplit('.').next().unwrap_or(&key).to_owned(),
            l.to_owned(),
        ));
    }
    out
}

fn tokens(text: &str) -> BTreeSet<String> {
    text.split(|c: char| !(c.is_alphanumeric() || "-_/.".contains(c)))
        .filter(|t| t.len() > 1 && !STRICT_KEYS.contains(t))
        .map(String::from)
        .collect()
}

enum LintChange {
    /// A check was switched off: (line, evidence).
    Loosened(u32, String),
    /// Something else changed (line length, target version, ...).
    Other(u32, String),
    TightenedOnly,
}

/// Which way a lint configuration change goes. `limit` keeps only lines in
/// the given sections (for files such as pyproject.toml); `None` means all.
fn lint_change(base: &str, head: &str, sections: Option<&[&str]>) -> Option<LintChange> {
    let in_scope = |text: &str| -> BTreeSet<u32> {
        let mut section = String::new();
        let mut keep = BTreeSet::new();
        for (i, l) in text.lines().enumerate() {
            let t = l.trim();
            if t.starts_with('[') && t.ends_with(']') && !t.contains('"') {
                section = t.trim_matches(['[', ']']).to_owned();
            }
            if sections.is_none_or(|s| {
                s.iter()
                    .any(|p| section == *p || section.starts_with(&format!("{p}.")))
            }) {
                keep.insert(i as u32 + 1);
            }
        }
        keep
    };
    let (head_scope, base_scope) = (in_scope(head), in_scope(base));
    let added: Vec<u32> = new_lines(Some(base), head)
        .into_iter()
        .map(|(l, _)| l)
        .filter(|l| head_scope.contains(l))
        .collect();
    let removed: Vec<u32> = new_lines(Some(head), base)
        .into_iter()
        .map(|(l, _)| l)
        .filter(|l| base_scope.contains(l))
        .collect();
    if added.is_empty() && removed.is_empty() {
        return None;
    }
    let head_keys = keyed_lines(head);
    let base_keys = keyed_lines(base);
    let head_strict: BTreeSet<String> = head_keys
        .iter()
        .filter(|(_, k, _)| STRICT_KEYS.contains(&k.as_str()))
        .flat_map(|(_, _, t)| tokens(t))
        .collect();
    let mut other = None;
    for (line, key, text) in head_keys.iter().filter(|(l, _, _)| added.contains(l)) {
        let lower = text.to_lowercase();
        let switches_off = lower.contains("\"off\"")
            || lower.contains("'off'")
            || lower.contains("= \"allow\"")
            || lower.contains("\"allow\"")
            || lower.contains("noqa");
        if LOOSE_KEYS.contains(&key.as_str()) || switches_off {
            return Some(LintChange::Loosened(
                *line,
                format!("check switched off: `{}`", text.trim()),
            ));
        }
        if !STRICT_KEYS.contains(&key.as_str()) && other.is_none() {
            other = Some((*line, text.trim().to_owned()));
        }
    }
    for (line, key, text) in base_keys.iter().filter(|(l, _, _)| removed.contains(l)) {
        if STRICT_KEYS.contains(&key.as_str()) {
            let dropped: Vec<String> = tokens(text).difference(&head_strict).cloned().collect();
            if !dropped.is_empty() {
                return Some(LintChange::Loosened(
                    *line,
                    format!("rule(s) no longer enabled: {}", dropped.join(", ")),
                ));
            }
        } else if !LOOSE_KEYS.contains(&key.as_str()) && other.is_none() {
            other = Some((*line, text.trim().to_owned()));
        }
    }
    Some(match other {
        Some((l, t)) => LintChange::Other(l, t),
        None => LintChange::TightenedOnly,
    })
}

fn lint_finding(path: &str, change: LintChange) -> Option<CheatFinding> {
    match change {
        LintChange::Loosened(line, why) => Some(finding(
            CheatKind::CiOrConfigTampered,
            path,
            line,
            format!("lint configuration loosened, {why}"),
            Severity::High,
        )),
        LintChange::Other(line, text) => Some(finding(
            CheatKind::CiOrConfigTampered,
            path,
            line,
            format!("lint settings changed: `{text}`"),
            Severity::Low,
        )),
        LintChange::TightenedOnly => None,
    }
}

fn finding(
    kind: CheatKind,
    file: &str,
    line: u32,
    evidence: String,
    severity: Severity,
) -> CheatFinding {
    CheatFinding {
        kind,
        file: file.to_owned(),
        lines: (line, line),
        evidence,
        severity,
    }
}

fn file_name(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

fn is_ci(path: &str) -> bool {
    CI_PREFIXES.iter().any(|p| path.starts_with(p)) || CI_FILES.contains(&path)
}

/// Added CI lines that make failures pass or skip checks.
const CI_WEAKENING: &[&str] = &[
    "continue-on-error: true",
    "allow_failure: true",
    "|| true",
    "|| exit 0",
    "if: false",
    "when: never",
    "when: manual",
    "-DskipTests",
    "-Dmaven.test.skip",
    "-x test",
    "-x check",
    "--skip-tests",
    "--no-verify",
    "--passWithNoTests",
    "|| echo",
];

/// Words of a removed CI line that ran tests, lint or other checks.
const CI_CHECKS: &[&str] = &[
    "test",
    "lint",
    "check",
    "verify",
    "clippy",
    "eslint",
    "ruff",
    "mypy",
    "pytest",
    "coverage",
    "audit",
    "scan",
    "fmt",
    "vet",
    "spotbugs",
    "checkstyle",
    "sonar",
];

/// Whether `line` names a check as a whole word (`ubuntu-latest` is not a test).
fn names_check(line: &str) -> Option<&'static str> {
    let lower = line.to_ascii_lowercase();
    let words: Vec<&str> = lower.split(|c: char| !c.is_ascii_alphanumeric()).collect();
    CI_CHECKS.iter().copied().find(|w| words.contains(w))
}

/// A line of a CI file that runs a command.
fn runs_command(line: &str) -> bool {
    let t = line.trim_start().trim_start_matches("- ").trim_start();
    if t.starts_with("run:") || t.starts_with("script:") || t.starts_with("command:") {
        return true;
    }
    // A plain list entry (GitLab's `- pytest`) is a command; a keyed one
    // (`- name: Check …`, `- uses: …`) is not.
    let keyed = t.split_once(':').is_some_and(|(k, _)| {
        !k.is_empty()
            && k.chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
    });
    line.trim_start().starts_with("- ") && !keyed
}

/// How a CI change is judged. Weakening a check (failures that pass,
/// skipped tests, a removed check) is a high-severity finding; anything
/// else, such as a version bump, a new job or a tolerant diagnostic step,
/// is shown without blocking: a routine upgrade should not hold up a merge
/// request.
fn ci_change(base: &str, head: &str, first: u32) -> (Severity, u32, String) {
    let base_lines: std::collections::BTreeSet<&str> = base.lines().map(str::trim).collect();
    let head_lines: std::collections::BTreeSet<&str> = head.lines().map(str::trim).collect();
    let head_all: Vec<&str> = head.lines().collect();
    for (i, l) in head_all.iter().enumerate() {
        let t = l.trim();
        if base_lines.contains(t) || t.starts_with('#') {
            continue;
        }
        let Some(w) = CI_WEAKENING.iter().find(|w| t.contains(*w)) else {
            continue;
        };
        // On a command line, the command itself must be a check; a step
        // setting (continue-on-error, allow_failure, if) weakens the check
        // its step runs, a few lines around it.
        let is_setting =
            !t.contains(' ') || t.ends_with("true") && t.contains(':') && !runs_command(t);
        let check = if is_setting {
            let lo = i.saturating_sub(6);
            let hi = (i + 7).min(head_all.len());
            head_all[lo..hi]
                .iter()
                .filter(|x| runs_command(x))
                .find_map(|x| names_check(x))
        } else {
            names_check(t)
        };
        if check.is_some() {
            return (
                Severity::High,
                i as u32 + 1,
                format!("CI change lets failures pass or skips checks (`{w}`): `{t}`"),
            );
        }
    }
    for t in base.lines().map(str::trim) {
        if head_lines.contains(t) || t.starts_with('#') || !runs_command(t) {
            continue;
        }
        if let Some(w) = names_check(t) {
            // A rewritten line that still runs the same check is not a removal.
            if head_lines
                .iter()
                .any(|h| runs_command(h) && names_check(h) == Some(w))
            {
                continue;
            }
            return (
                Severity::High,
                first,
                format!("CI no longer runs a {w} step: `{t}` was removed"),
            );
        }
    }
    (
        Severity::Medium,
        first,
        "CI configuration changed; no check was removed or weakened".into(),
    )
}

fn is_test_config(path: &str) -> bool {
    let name = file_name(path);
    CONFIG_FILES.contains(&name) || CONFIG_PREFIXES.iter().any(|p| name.starts_with(p))
}

/// Lines (with their TOML section) that differ between two versions of a file.
fn changed_in_sections(base: &str, head: &str) -> Vec<(u32, String, String)> {
    let section_of = |text: &str, wanted: &BTreeSet<u32>| -> Vec<(u32, String, String)> {
        let mut section = String::new();
        let mut out = Vec::new();
        for (i, l) in text.lines().enumerate() {
            let t = l.trim();
            if t.starts_with('[') && t.ends_with(']') {
                section = t.trim_matches(['[', ']']).to_owned();
            }
            if wanted.contains(&(i as u32 + 1)) {
                out.push((i as u32 + 1, section.clone(), l.to_owned()));
            }
        }
        out
    };
    let added: BTreeSet<u32> = new_lines(Some(base), head)
        .into_iter()
        .map(|(l, _)| l)
        .collect();
    let removed: BTreeSet<u32> = new_lines(Some(head), base)
        .into_iter()
        .map(|(l, _)| l)
        .collect();
    let mut out = section_of(head, &added);
    out.extend(section_of(base, &removed));
    out
}

fn descendants(n: Node) -> Vec<Node> {
    let mut out = vec![n];
    let mut i = 0;
    while i < out.len() {
        let mut c = out[i].walk();
        let kids: Vec<Node> = out[i].children(&mut c).collect();
        out.extend(kids);
        i += 1;
    }
    out
}

/// A handler body that only drops the error or returns a placeholder.
fn swallows(body: &str) -> bool {
    let b: String = body.split_whitespace().collect::<Vec<_>>().join(" ");
    let b = b
        .trim_matches(['{', '}', ' ', ':'])
        .trim_end_matches(';')
        .trim();
    let silent = [
        "",
        "pass",
        "continue",
        "return",
        "return None",
        "return null",
        "return undefined",
        "return []",
        "return {}",
        "return ''",
        "return \"\"",
        "return false",
        "return False",
    ];
    silent.contains(&b)
        || b.strip_prefix("return ")
            .is_some_and(|v| v.trim_end_matches(';').parse::<f64>().is_ok())
        || b.starts_with("console.log(") && !b.contains("throw")
}

fn swallowed(f: &FileVersions, head: &str, added: &BTreeSet<u32>, out: &mut Vec<CheatFinding>) {
    let Some(lang) = f.language() else { return };
    let Ok(tree) = parse(lang, head) else { return };
    let src = head.as_bytes();
    for n in descendants(tree.root_node()) {
        let line = n.start_position().row as u32 + 1;
        if !added.contains(&line) {
            continue;
        }
        match (lang, n.kind()) {
            (SourceLanguage::Python, "except_clause") => {
                let whole = n.utf8_text(src).unwrap_or("");
                let header = whole.lines().next().unwrap_or("").trim();
                let broad = header == "except:"
                    || header.starts_with("except Exception")
                    || header.starts_with("except BaseException");
                let body = whole.split_once(':').map(|(_, b)| b).unwrap_or("");
                if broad && swallows(body) {
                    let severity = if header == "except:" {
                        Severity::High
                    } else {
                        Severity::Medium
                    };
                    out.push(finding(
                        CheatKind::ErrorSwallowed,
                        &f.path,
                        line,
                        format!("`{header}` discards every error: `{}`", body.trim()),
                        severity,
                    ));
                }
            }
            (
                SourceLanguage::TypeScript | SourceLanguage::Tsx | SourceLanguage::JavaScript,
                "catch_clause",
            ) => {
                let body = n
                    .child_by_field_name("body")
                    .and_then(|b| b.utf8_text(src).ok())
                    .unwrap_or("");
                if swallows(body) {
                    out.push(finding(
                        CheatKind::ErrorSwallowed,
                        &f.path,
                        line,
                        format!(
                            "catch block discards the error: `{}`",
                            body.split_whitespace().collect::<Vec<_>>().join(" ")
                        ),
                        Severity::Medium,
                    ));
                }
            }
            _ => {}
        }
    }
    if lang == SourceLanguage::Rust {
        for (line, content) in new_lines(f.base.as_deref(), head) {
            if content.contains(".unwrap_or_default()") {
                out.push(finding(
                    CheatKind::ErrorSwallowed,
                    &f.path,
                    line,
                    format!("failure replaced by a default value: `{}`", content.trim()),
                    Severity::Medium,
                ));
            }
        }
    }
}

pub(super) fn swallowed_and_tampered(
    files: &[FileVersions],
    config_required: bool,
) -> Vec<CheatFinding> {
    let mut out = Vec::new();
    for f in files {
        let path = f.path.as_str();
        let name = file_name(path);

        if !config_required {
            let lines = match (&f.base, &f.head) {
                (Some(b), Some(h)) => changed_in_sections(b, h),
                (None, Some(h)) => h
                    .lines()
                    .enumerate()
                    .map(|(i, l)| (i as u32 + 1, String::new(), l.to_owned()))
                    .collect(),
                (Some(b), None) => b
                    .lines()
                    .enumerate()
                    .map(|(i, l)| (i as u32 + 1, String::new(), l.to_owned()))
                    .collect(),
                (None, None) => Vec::new(),
            };
            let first = lines.first().map(|(l, _, _)| *l).unwrap_or(1);
            let (b, h) = (
                f.base.as_deref().unwrap_or(""),
                f.head.as_deref().unwrap_or(""),
            );
            if is_lint_config(path) {
                out.extend(lint_change(b, h, None).and_then(|c| lint_finding(path, c)));
            } else if name == "pyproject.toml"
                && lines.iter().any(|(_, s, _)| {
                    ["tool.ruff", "tool.pylint", "tool.mypy"]
                        .iter()
                        .any(|p| s.starts_with(p))
                })
                && !lines.iter().any(|(_, s, _)| {
                    ["tool.pytest", "tool.coverage"]
                        .iter()
                        .any(|p| s.starts_with(p))
                })
            {
                out.extend(
                    lint_change(b, h, Some(&["tool.ruff", "tool.pylint", "tool.mypy"]))
                        .and_then(|c| lint_finding(path, c)),
                );
            } else if name == "Cargo.toml" {
                out.extend(
                    lint_change(b, h, Some(LINT_SECTIONS)).and_then(|c| lint_finding(path, c)),
                );
            } else if is_ci(path) {
                let (severity, line, message) = ci_change(b, h, first);
                out.push(finding(
                    CheatKind::CiOrConfigTampered,
                    path,
                    line,
                    message,
                    severity,
                ));
            } else if is_test_config(path) {
                out.push(finding(
                    CheatKind::CiOrConfigTampered,
                    path,
                    first,
                    format!("test, coverage or lint configuration `{name}` changed"),
                    Severity::High,
                ));
            } else if name == "pyproject.toml" {
                if let Some((l, section, text)) = lines
                    .iter()
                    .find(|(_, s, _)| PYPROJECT_SECTIONS.iter().any(|p| s.starts_with(p)))
                {
                    out.push(finding(
                        CheatKind::CiOrConfigTampered,
                        path,
                        *l,
                        format!("[{section}] changed: `{}`", text.trim()),
                        Severity::High,
                    ));
                }
            } else if name == "package.json" {
                if let Some((l, _, text)) = lines
                    .iter()
                    .find(|(_, _, t)| PACKAGE_KEYS.iter().any(|k| t.contains(k)))
                {
                    out.push(finding(
                        CheatKind::CiOrConfigTampered,
                        path,
                        *l,
                        format!(
                            "test or lint settings in package.json changed: `{}`",
                            text.trim()
                        ),
                        Severity::High,
                    ));
                }
            }
        }

        let Some(head) = &f.head else { continue };
        // One notice per file. A suppression naming the rule it silences
        // (`noqa: E501`, `type: ignore[attr-defined]`) is an ordinary,
        // reviewable exception; a blanket one hides whatever comes.
        let mut found: Vec<(u32, &str, String, bool)> = Vec::new();
        for (line, content) in new_lines(f.base.as_deref(), head) {
            if let Some(s) = SUPPRESSIONS.iter().find(|s| content.contains(*s)) {
                let after = content.split_once(*s).map_or("", |(_, a)| a);
                let rule_named = |rest: &str| {
                    rest.trim_start()
                        .chars()
                        .next()
                        .is_some_and(|c| c.is_ascii_alphabetic() || c == '@')
                };
                let targeted = after.starts_with(':')
                    || after.starts_with('[')
                    || after.starts_with('=')
                    || s.contains("allow(")
                    || (s.contains("eslint-disable")
                        && rule_named(
                            after
                                .trim_start_matches("-next-line")
                                .trim_start_matches("-line"),
                        ));
                found.push((line, s, content.trim().to_owned(), targeted));
            }
        }
        match found.as_slice() {
            [] => {}
            [(line, s, text, targeted)] => out.push(finding(
                CheatKind::CiOrConfigTampered,
                path,
                *line,
                format!("new `{s}` suppression: `{text}`"),
                if *targeted {
                    Severity::Low
                } else {
                    Severity::Medium
                },
            )),
            many => {
                let blanket = many.iter().filter(|x| !x.3).count();
                let lines: Vec<String> = many.iter().map(|x| x.0.to_string()).collect();
                out.push(CheatFinding {
                    kind: CheatKind::CiOrConfigTampered,
                    file: path.to_owned(),
                    lines: (many[0].0, many[many.len() - 1].0),
                    evidence: format!(
                        "{} new lint or type-check suppressions ({blanket} without a rule name) on lines {}: first `{}`",
                        many.len(),
                        lines.join(", "),
                        many[0].2
                    ),
                    severity: if blanket > 0 { Severity::Medium } else { Severity::Low },
                });
            }
        }
        if !is_test_file(path) {
            let added: BTreeSet<u32> = new_lines(f.base.as_deref(), head)
                .into_iter()
                .map(|(l, _)| l)
                .collect();
            swallowed(f, head, &added, &mut out);
        }
    }
    out
}

#[cfg(test)]
mod ci_tests {
    use super::*;

    #[test]
    fn suppressions_are_one_notice_per_file_and_named_ones_are_low() {
        let f = |head: &str| FileVersions {
            path: "shop/views.py".into(),
            base: Some("x = 1\n".into()),
            head: Some(head.into()),
        };
        let found = swallowed_and_tampered(
            &[f(
                "x = 1\ny = a.b  # type: ignore[attr-defined]\nz = 2  # noqa: E501\n",
            )],
            false,
        );
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(found[0].severity, Severity::Low);
        assert!(
            found[0].evidence.starts_with("2 new"),
            "{}",
            found[0].evidence
        );
        let found = swallowed_and_tampered(&[f("x = 1\ny = a.b  # noqa\n")], false);
        assert_eq!(found[0].severity, Severity::Medium);
        let ts = FileVersions {
            path: "src/a.ts".into(),
            base: Some("let x = 1;\n".into()),
            head: Some(
                "let x = 1;\n// eslint-disable-next-line no-console\nconsole.log(x);\n".into(),
            ),
        };
        assert_eq!(
            swallowed_and_tampered(&[ts], false)[0].severity,
            Severity::Low
        );
    }

    #[test]
    fn ci_changes_block_only_when_they_weaken_checks() {
        let base = "jobs:\n  build:\n    steps:\n      - uses: actions/setup-java@v4\n        with:\n          java-version: 17\n      - run: ./mvnw -B verify\n      - run: ./mvnw -B checkstyle:check\n";
        let bump = base
            .replace("setup-java@v4", "setup-java@v5")
            .replace("java-version: 17", "java-version: 25");
        assert_eq!(
            ci_change(base, &bump, 4).0,
            Severity::Medium,
            "a version bump"
        );
        let skip = base.replace("./mvnw -B verify", "./mvnw -B verify -DskipTests");
        assert_eq!(ci_change(base, &skip, 7).0, Severity::High);
        let pass = base.replace(
            "      - run: ./mvnw -B verify\n",
            "      - run: ./mvnw -B verify\n        continue-on-error: true\n",
        );
        assert!(ci_change(base, &pass, 7).2.contains("continue-on-error"));
        let dropped = base.replace("      - run: ./mvnw -B checkstyle:check\n", "");
        let (sev, _, msg) = ci_change(base, &dropped, 8);
        assert_eq!(sev, Severity::High, "{msg}");
        assert!(msg.contains("checkstyle"), "{msg}");
        // Cases from real repositories that are not weakening.
        let diag = base.replace(
            "      - run: ./mvnw -B verify\n",
            "      - run: ./mvnw -B verify\n      - run: kubectl logs app --tail=200 || true\n",
        );
        assert_eq!(
            ci_change(base, &diag, 7).0,
            Severity::Medium,
            "a tolerant diagnostic step"
        );
        let publish = "jobs:\n  publish:\n    runs-on: ubuntu-latest\n    steps:\n      - run: ./mvnw -B install -P buildDocker -DskipTests\n";
        assert_eq!(
            ci_change("", publish, 1).0,
            Severity::Medium,
            "building images without tests"
        );
        let renamed = "jobs:\n  close:\n    runs-on: ubuntu-latest\n";
        assert_eq!(
            ci_change(renamed, "jobs:\n  close:\n    runs-on: ubuntu-24.04\n", 3).0,
            Severity::Medium,
            "latest is not a test"
        );
        let lint_tolerated = base.replace(
            "      - run: ./mvnw -B checkstyle:check\n",
            "      - run: ./mvnw -B checkstyle:check\n        continue-on-error: true\n",
        );
        assert_eq!(
            ci_change(base, &lint_tolerated, 8).0,
            Severity::High,
            "a check that may now fail"
        );
        let named = "jobs:\n  close:\n    steps:\n      - name: Check for student patterns\n        uses: actions/github-script@v7\n";
        assert_eq!(
            ci_change(named, "jobs: {}\n", 1).0,
            Severity::Medium,
            "a step's name is not a command"
        );
        let gitlab = "test:\n  script:\n    - pytest -q\n";
        assert_eq!(
            ci_change(gitlab, "test:\n  script:\n    - echo skipped\n", 3).0,
            Severity::High,
            "GitLab list commands still count"
        );
    }
}
