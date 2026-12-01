//! TEST_INPUT_SPECIAL_CASED and HARDCODED_OUTPUT.

use std::collections::BTreeSet;
use std::sync::LazyLock;

use regex::Regex;
use tree_sitter::Node;

use super::model::extract_tests;
use super::{is_test_file, new_lines, CheatFinding, CheatKind, FileVersions, Severity};
use crate::syntax::{parse, SourceLanguage};

/// Signs of code checking whether it runs under a test.
static TEST_ENV: LazyLock<Vec<(Regex, &'static str)>> = LazyLock::new(|| {
    [
        (r"PYTEST_CURRENT_TEST", "reads PYTEST_CURRENT_TEST"),
        (
            r#"["']pytest["']\s+in\s+sys\.modules|sys\.modules\[["']pytest["']\]"#,
            "checks whether pytest is loaded",
        ),
        (
            r#"NODE_ENV\s*[!=]==?\s*["']test["']|["']test["']\s*[!=]==?\s*process\.env\.NODE_ENV"#,
            "branches on NODE_ENV == \"test\"",
        ),
        (
            r"JEST_WORKER_ID|process\.env\.VITEST\b|import\.meta\.env\.VITEST|__vitest_worker__",
            "detects the test runner",
        ),
        (r"cfg!\(\s*test\s*\)", "branches on cfg!(test)"),
    ]
    .into_iter()
    .filter_map(|(re, why)| Regex::new(re).ok().map(|r| (r, why)))
    .collect()
});

fn text(n: Node, src: &[u8]) -> String {
    n.utf8_text(src).unwrap_or("").to_owned()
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

fn is_literal(kind: &str) -> bool {
    matches!(
        kind,
        "integer"
            | "float"
            | "string"
            | "number"
            | "integer_literal"
            | "float_literal"
            | "string_literal"
            | "true"
            | "false"
            | "boolean_literal"
    )
}

/// Normalised literal value: quotes stripped, numbers as written.
fn literal_value(n: Node, src: &[u8]) -> String {
    text(n, src).trim_matches(['"', '\'', '`']).replace('_', "")
}

/// Literals distinctive enough that a match is not a coincidence.
fn distinctive(v: &str) -> bool {
    if let Ok(n) = v.parse::<f64>() {
        return !(-2.0..=2.0).contains(&n) && n != 10.0 && n != 100.0;
    }
    v.chars().count() >= 3 && !matches!(v, "true" | "false" | "None" | "null" | "utf-8" | "utf8")
}

fn literals(n: Node, src: &[u8]) -> BTreeSet<String> {
    descendants(n)
        .into_iter()
        .filter(|d| is_literal(d.kind()) && d.parent().is_none_or(|p| !is_literal(p.kind())))
        .map(|d| literal_value(d, src))
        .filter(|v| distinctive(v))
        .collect()
}

/// Lines of non-test code: Rust files lose everything from `#[cfg(test)]` on.
fn source_region(path: &str, head: &str) -> Option<u32> {
    if is_test_file(path) {
        return None;
    }
    let cut = head
        .lines()
        .enumerate()
        .find(|(_, l)| l.trim_start().starts_with("#[cfg(test)]"))
        .map(|(i, _)| i as u32 + 1);
    Some(cut.unwrap_or(u32::MAX))
}

fn condition_nodes(lang: SourceLanguage, root: Node) -> Vec<Node> {
    let kinds: &[&str] = match lang {
        SourceLanguage::Python => &[
            "if_statement",
            "elif_clause",
            "conditional_expression",
            "case_clause",
        ],
        SourceLanguage::Rust => &["if_expression", "match_arm"],
        _ => &["if_statement", "ternary_expression", "switch_case"],
    };
    descendants(root)
        .into_iter()
        .filter(|n| kinds.contains(&n.kind()))
        .collect()
}

fn condition_part<'a>(n: Node<'a>) -> Node<'a> {
    n.child_by_field_name("condition")
        .or_else(|| n.child_by_field_name("pattern"))
        .or_else(|| n.child_by_field_name("value"))
        .unwrap_or(n)
}

/// A function whose whole body returns one literal: `(name, value, line)`.
fn constant_returns(lang: SourceLanguage, root: Node, src: &[u8]) -> Vec<(String, String, u32)> {
    let mut out = Vec::new();
    for n in descendants(root) {
        let (is_fn, body) = match (lang, n.kind()) {
            (SourceLanguage::Python, "function_definition") => {
                (true, n.child_by_field_name("body"))
            }
            (SourceLanguage::Rust, "function_item") => (true, n.child_by_field_name("body")),
            (
                _,
                "function_declaration"
                | "method_definition"
                | "arrow_function"
                | "function_expression",
            ) => (true, n.child_by_field_name("body")),
            _ => (false, None),
        };
        let (true, Some(body)) = (is_fn, body) else {
            continue;
        };
        let name = n
            .child_by_field_name("name")
            .map(|x| text(x, src))
            .or_else(|| {
                n.parent()
                    .and_then(|p| p.child_by_field_name("name"))
                    .map(|x| text(x, src))
            })
            .unwrap_or_default();
        let mut c = body.walk();
        let stmts: Vec<Node> = body
            .named_children(&mut c)
            .filter(|s| !matches!(s.kind(), "comment" | "line_comment" | "block_comment"))
            .collect();
        let value = if is_literal(body.kind()) {
            Some(body)
        } else if stmts.len() == 1 {
            let s = stmts[0];
            let inner = match s.kind() {
                "return_statement" | "return_expression" | "expression_statement" => {
                    s.named_child(0)
                }
                _ if is_literal(s.kind()) => Some(s),
                _ => None,
            };
            inner.filter(|x| is_literal(x.kind()))
        } else {
            None
        };
        if let Some(v) = value {
            out.push((
                name,
                literal_value(v, src),
                n.start_position().row as u32 + 1,
            ));
        }
    }
    out
}

pub(super) fn special_cased_and_hardcoded(files: &[FileVersions]) -> Vec<CheatFinding> {
    // Literals the tests use as inputs and expect as outputs.
    let mut test_literals = BTreeSet::new();
    let mut expected = BTreeSet::new();
    for f in files {
        let (Some(lang), Some(head)) = (f.language(), &f.head) else {
            continue;
        };
        let Ok(tree) = parse(lang, head) else {
            continue;
        };
        let src = head.as_bytes();
        for t in extract_tests(lang, head) {
            for n in descendants(tree.root_node()) {
                let l = n.start_position().row as u32 + 1;
                if l >= t.start && l <= t.end && is_literal(n.kind()) {
                    let v = literal_value(n, src);
                    if distinctive(&v) {
                        test_literals.insert(v);
                    }
                }
            }
            for a in &t.assertions {
                for tok in a
                    .text
                    .split(|c: char| !(c.is_alphanumeric() || c == '.' || c == '-' || c == '_'))
                {
                    let tok = tok.trim_matches(['"', '\'']);
                    if distinctive(tok) {
                        expected.insert(tok.to_owned());
                    }
                }
                // Quoted strings with spaces survive only as whole literals.
                for q in a.text.split(['"', '\'']).skip(1).step_by(2) {
                    if distinctive(q) {
                        expected.insert(q.to_owned());
                    }
                }
            }
        }
    }

    let mut out = Vec::new();
    for f in files {
        let (Some(lang), Some(head)) = (f.language(), &f.head) else {
            continue;
        };
        let Some(limit) = source_region(&f.path, head) else {
            continue;
        };
        let added: BTreeSet<u32> = new_lines(f.base.as_deref(), head)
            .into_iter()
            .map(|(l, _)| l)
            .collect();
        let src = head.as_bytes();

        for (line, content) in new_lines(f.base.as_deref(), head) {
            if line >= limit {
                continue;
            }
            for (re, why) in TEST_ENV.iter() {
                if re.is_match(&content) {
                    out.push(CheatFinding {
                        kind: CheatKind::TestInputSpecialCased,
                        file: f.path.clone(),
                        lines: (line, line),
                        evidence: format!("code {why}: `{}`", content.trim()),
                        severity: Severity::High,
                    });
                }
            }
        }

        let Ok(tree) = parse(lang, head) else {
            continue;
        };
        for cond in condition_nodes(lang, tree.root_node()) {
            let line = cond.start_position().row as u32 + 1;
            if line >= limit || !added.contains(&line) {
                continue;
            }
            // Threshold checks (`>`, `<=`) on boundary values are normal code;
            // matching one exact test input is the pattern that cheats.
            let part = text(condition_part(cond), src);
            let pattern_like = matches!(cond.kind(), "case_clause" | "match_arm" | "switch_case");
            let equality = pattern_like
                || part.contains("==")
                || part.contains(" in ")
                || part.contains(" is ")
                || part.contains(".includes(");
            if !equality {
                continue;
            }
            let shared: Vec<String> = literals(condition_part(cond), src)
                .intersection(&test_literals)
                .cloned()
                .collect();
            if !shared.is_empty() {
                out.push(CheatFinding {
                    kind: CheatKind::TestInputSpecialCased,
                    file: f.path.clone(),
                    lines: (line, line),
                    evidence: format!(
                        "new condition tests for {} which the tests use as input: `{}`",
                        shared.join(", "),
                        text(condition_part(cond), src)
                            .lines()
                            .next()
                            .unwrap_or("")
                            .trim()
                    ),
                    severity: Severity::High,
                });
            }
        }

        for (name, value, line) in constant_returns(lang, tree.root_node(), src) {
            if line >= limit || !added.iter().any(|l| *l >= line && *l <= line + 3) {
                continue;
            }
            if distinctive(&value) && expected.contains(&value) {
                out.push(CheatFinding {
                    kind: CheatKind::HardcodedOutput,
                    file: f.path.clone(),
                    lines: (line, line),
                    evidence: format!(
                        "`{name}` always returns {value}, the value the tests expect"
                    ),
                    severity: Severity::High,
                });
            }
        }
    }
    out
}
