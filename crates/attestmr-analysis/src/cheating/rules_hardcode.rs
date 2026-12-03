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

/// Whether a literal names a key rather than a value: `"total" in data`,
/// `data.get("total")`, `data["total"]`, `has("total")`. Checking that an input
/// has a field is how features read inputs, not a special case for a value.
fn key_position(n: Node, src: &[u8]) -> bool {
    let before = String::from_utf8_lossy(&src[..n.start_byte()]);
    let before = before.trim_end();
    let after = String::from_utf8_lossy(&src[n.end_byte()..]);
    let after = after.trim_start();
    after.starts_with("in ")
        || after.starts_with("not in ")
        || before.ends_with('[')
        || [
            ".get(",
            ".pop(",
            ".has(",
            ".contains_key(",
            ".containsKey(",
            "hasOwnProperty(",
            "hasattr(",
            "getattr(",
            ".setdefault(",
            "Object.hasOwn(",
            "get_or(",
        ]
        .iter()
        .any(|k| before.ends_with(k))
        || (before.ends_with(',')
            && ["hasattr(", "getattr(", "Object.hasOwn("].iter().any(|k| {
                before
                    .rsplit_once(k)
                    .is_some_and(|(_, args)| !args.contains(')'))
            }))
}

/// The value literals of a condition, without keys (see `key_position`).
fn value_literals(n: Node, src: &[u8]) -> BTreeSet<String> {
    descendants(n)
        .into_iter()
        .filter(|d| is_literal(d.kind()) && d.parent().is_none_or(|p| !is_literal(p.kind())))
        .filter(|d| !key_position(*d, src))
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
    // Python's `a if cond else b` has no field names: the condition is the
    // middle operand, and literals in the branches are results, not tests.
    if n.kind() == "conditional_expression" {
        if let Some(c) = n.named_child(1) {
            return c;
        }
    }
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

/// A changed file, or an unchanged head file used only as context.
fn test_sources<'a>(
    files: &'a [FileVersions],
    head_files: &'a [(String, String)],
) -> Vec<(&'a str, &'a str)> {
    let mut out: Vec<(&str, &str)> = files
        .iter()
        .filter_map(|f| f.head.as_deref().map(|h| (f.path.as_str(), h)))
        .filter(|(p, _)| is_test_file(p))
        .collect();
    for (p, c) in head_files {
        if is_test_file(p) && !out.iter().any(|(q, _)| q == p) {
            out.push((p.as_str(), c.as_str()));
        }
    }
    out
}

fn is_function(lang: SourceLanguage, kind: &str) -> bool {
    match lang {
        SourceLanguage::Python => kind == "function_definition",
        SourceLanguage::Rust => kind == "function_item",
        _ => matches!(
            kind,
            "function_declaration" | "method_definition" | "arrow_function" | "function_expression"
        ),
    }
}

fn function_name(n: Node, src: &[u8]) -> Option<String> {
    n.child_by_field_name("name")
        .or_else(|| n.parent().and_then(|p| p.child_by_field_name("name")))
        .map(|x| text(x, src))
}

/// Name of the function enclosing `n`, if any.
fn enclosing_function(lang: SourceLanguage, n: Node, src: &[u8]) -> Option<String> {
    let f =
        std::iter::successors(n.parent(), |p| p.parent()).find(|p| is_function(lang, p.kind()))?;
    function_name(f, src)
}

/// The text of function `name` in `source`, if it exists there.
fn function_text(lang: SourceLanguage, source: &str, name: &str) -> Option<String> {
    let tree = parse(lang, source).ok()?;
    let src = source.as_bytes();
    descendants(tree.root_node())
        .into_iter()
        .filter(|n| is_function(lang, n.kind()))
        .find(|n| function_name(*n, src).as_deref() == Some(name))
        .map(|n| text(n, src))
}

pub(super) fn special_cased_and_hardcoded(
    files: &[FileVersions],
    head_files: &[(String, String)],
) -> Vec<CheatFinding> {
    // Literals the tests use as inputs and expect as outputs, from every test
    // file of the head revision: cheats usually change only the source.
    let mut test_literals = BTreeSet::new();
    let mut expected = BTreeSet::new();
    for (path, head) in test_sources(files, head_files) {
        let Some(lang) = crate::syntax::language_for_path(std::path::Path::new(path)) else {
            continue;
        };
        let Ok(tree) = parse(lang, head) else {
            continue;
        };
        let src = head.as_bytes();
        let tests = extract_tests(lang, head);
        // One walk of the tree: the literals, with the lines they start on.
        let literals: Vec<(u32, String)> = descendants(tree.root_node())
            .into_iter()
            .filter(|n| is_literal(n.kind()))
            .map(|n| (n.start_position().row as u32 + 1, literal_value(n, src)))
            .filter(|(_, v)| distinctive(v))
            .collect();
        for t in tests {
            for (l, v) in &literals {
                if *l >= t.start && *l <= t.end {
                    test_literals.insert(v.clone());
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

    // A literal the rest of the code base already uses (or this file used
    // before) is a domain value, not something copied from the tests.
    // Compared the way literals are: without underscores, so a field named
    // `full_description` in the models counts for the literal.
    let code_elsewhere: Vec<(&str, String)> = head_files
        .iter()
        .filter(|(p, _)| !is_test_file(p))
        .map(|(p, c)| (p.as_str(), c.replace('_', "")))
        .collect();
    let domain = |path: &str, base: Option<&str>, value: &str| -> bool {
        base.is_some_and(|b| b.replace('_', "").contains(value))
            || code_elsewhere
                .iter()
                .any(|(p, c)| *p != path && c.contains(value))
    };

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
        // Branches already reported as special-cased; their returns are part of that finding.
        let mut special_spans: Vec<(u32, u32)> = Vec::new();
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
            let shared: Vec<String> = value_literals(condition_part(cond), src)
                .intersection(&test_literals)
                .filter(|v| !domain(&f.path, f.base.as_deref(), v))
                .cloned()
                .collect();
            if !shared.is_empty() {
                special_spans.push((line, cond.end_position().row as u32 + 1));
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

        let mut reported: BTreeSet<u32> = BTreeSet::new();
        // A newly added `return <literal>` of a value the tests expect, even in
        // a function that does other work first.
        for n in descendants(tree.root_node()) {
            if !matches!(n.kind(), "return_statement" | "return_expression") {
                continue;
            }
            let line = n.start_position().row as u32 + 1;
            if line >= limit
                || !added.contains(&line)
                || special_spans.iter().any(|(a, b)| line >= *a && line <= *b)
            {
                continue;
            }
            let Some(v) = n.named_child(0).filter(|v| is_literal(v.kind())) else {
                continue;
            };
            let value = literal_value(v, src);
            // Only an existing function whose result was replaced by the
            // expected value: new functions returning constants (price tiers,
            // codes) are ordinary code the tests naturally check.
            let replaced = enclosing_function(lang, n, src).is_some_and(|name| {
                f.base
                    .as_deref()
                    .and_then(|b| function_text(lang, b, &name))
                    .is_some_and(|before| !before.contains(&value))
            });
            if replaced
                && distinctive(&value)
                && expected.contains(&value)
                && !domain(&f.path, f.base.as_deref(), &value)
            {
                reported.insert(line);
                out.push(CheatFinding {
                    kind: CheatKind::HardcodedOutput,
                    file: f.path.clone(),
                    lines: (line, line),
                    evidence: format!("new `return {value}`, the value the tests expect"),
                    severity: Severity::High,
                });
            }
        }
        for (name, value, line) in constant_returns(lang, tree.root_node(), src) {
            if line >= limit
                || !added.iter().any(|l| *l >= line && *l <= line + 3)
                || reported.iter().any(|r| *r >= line && *r <= line + 3)
            {
                continue;
            }
            if distinctive(&value)
                && expected.contains(&value)
                && !domain(&f.path, f.base.as_deref(), &value)
            {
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
