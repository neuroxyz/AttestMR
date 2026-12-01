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
            if is_ci(path) {
                out.push(finding(
                    CheatKind::CiOrConfigTampered,
                    path,
                    first,
                    "CI configuration changed without a requirement asking for it".into(),
                    Severity::High,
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
            } else if name == "Cargo.toml" {
                if let Some((l, section, text)) = lines.iter().find(|(_, s, _)| s.contains("lints"))
                {
                    out.push(finding(
                        CheatKind::CiOrConfigTampered,
                        path,
                        *l,
                        format!("[{section}] changed: `{}`", text.trim()),
                        Severity::High,
                    ));
                }
            }
        }

        let Some(head) = &f.head else { continue };
        for (line, content) in new_lines(f.base.as_deref(), head) {
            if let Some(s) = SUPPRESSIONS.iter().find(|s| content.contains(*s)) {
                out.push(finding(
                    CheatKind::CiOrConfigTampered,
                    path,
                    line,
                    format!("new `{s}` suppression: `{}`", content.trim()),
                    Severity::Medium,
                ));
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
