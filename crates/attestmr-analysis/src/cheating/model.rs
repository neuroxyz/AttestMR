//! Tests and assertions as the cheating rules see them, extracted with
//! tree-sitter from Python, TypeScript/JavaScript and Rust.

use tree_sitter::Node;

use crate::syntax::{parse, SourceLanguage};

#[derive(Debug, Clone, PartialEq)]
pub enum AssertKind {
    /// Exact comparison: `assert a == b`, `toBe`, `toEqual`, `assert_eq!`.
    Equality,
    /// Truthiness only: `assert x`, `toBeTruthy`, `toBeDefined`, `assert!(x)`.
    Truthiness,
    /// Approximate comparison with a tolerance (relative or absolute), if known.
    Approx(Option<f64>),
    /// Expects an exception or error; `type_name` is what is expected.
    Raises(Option<String>),
    /// Ordering comparison against a bound: `assert a > 0`, `toBeGreaterThan(0)`.
    Range(String),
    Other,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Assertion {
    pub kind: AssertKind,
    /// What is being checked (left side or `expect(...)` argument), whitespace-collapsed.
    pub subject: String,
    pub text: String,
    pub line: u32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct TestCase {
    /// Function name or test title.
    pub name: String,
    pub start: u32,
    pub end: u32,
    pub assertions: Vec<Assertion>,
    /// Why the test does not run, if it is skipped/focused/ignored.
    pub skip: Option<String>,
    /// A `return` before the first assertion makes the rest dead code.
    pub early_return: bool,
    /// Every such return sits under a condition (`if`, `let ... else`):
    /// often a skip when Docker or an opt-in variable is missing, sometimes
    /// a cheat (`if CI: return`), so it is reported at a lower severity.
    pub early_return_conditional: bool,
    /// Body with the name removed and whitespace collapsed, to recognise renames.
    pub body_fingerprint: String,
}

fn text(n: Node, src: &[u8]) -> String {
    n.utf8_text(src)
        .unwrap_or("")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn line(n: Node) -> u32 {
    n.start_position().row as u32 + 1
}

fn walk<'a>(n: Node<'a>, out: &mut Vec<Node<'a>>) {
    out.push(n);
    let mut c = n.walk();
    for child in n.children(&mut c) {
        walk(child, out);
    }
}

/// Whether `n` runs only under a condition, looking up to the test body.
fn conditional(n: Node, body_start: usize) -> bool {
    let mut cur = n.parent();
    while let Some(p) = cur {
        if p.start_byte() < body_start {
            return false;
        }
        if matches!(
            p.kind(),
            "if_statement"
                | "if_expression"
                | "else_clause"
                | "let_declaration"
                | "match_expression"
                | "conditional_expression"
                | "ternary_expression"
                | "try_statement"
                | "catch_clause"
                | "except_clause"
                | "with_statement"
        ) {
            return true;
        }
        cur = p.parent();
    }
    false
}

fn descendants(n: Node) -> Vec<Node> {
    let mut v = Vec::new();
    walk(n, &mut v);
    v
}

fn parse_float(s: &str) -> Option<f64> {
    s.trim().replace('_', "").parse::<f64>().ok()
}

pub fn extract_tests(language: SourceLanguage, source: &str) -> Vec<TestCase> {
    let Ok(tree) = parse(language, source) else {
        return Vec::new();
    };
    let src = source.as_bytes();
    let root = tree.root_node();
    match language {
        SourceLanguage::Python => python_tests(root, src),
        SourceLanguage::TypeScript | SourceLanguage::Tsx | SourceLanguage::JavaScript => {
            ts_tests(root, src)
        }
        SourceLanguage::Rust => rust_tests(root, src),
    }
}

fn fingerprint(body: &str, name: &str) -> String {
    body.replace(name, "")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn python_assertion(n: Node, src: &[u8]) -> Option<Assertion> {
    match n.kind() {
        "assert_statement" => {
            let expr = n.named_child(0)?;
            let t = text(n, src);
            let (kind, subject) = if expr.kind() == "comparison_operator" {
                let ops: Vec<String> = {
                    let mut c = expr.walk();
                    expr.children(&mut c)
                        .filter(|ch| !ch.is_named())
                        .map(|ch| text(ch, src))
                        .collect()
                };
                let left = expr
                    .named_child(0)
                    .map(|l| text(l, src))
                    .unwrap_or_default();
                let right = expr
                    .named_child(1)
                    .map(|r| text(r, src))
                    .unwrap_or_default();
                if right.contains("approx(") {
                    (AssertKind::Approx(approx_tolerance(&right)), left)
                } else if ops.iter().any(|o| o == "==") {
                    (AssertKind::Equality, left)
                } else if ops.iter().any(|o| o == "is not" || o == "!=")
                    && (right == "None" || right == "False")
                {
                    (AssertKind::Truthiness, left)
                } else if ops.len() == 1 && ["<", ">", "<=", ">="].contains(&ops[0].as_str()) {
                    (AssertKind::Range(right.clone()), left)
                } else {
                    (AssertKind::Other, left)
                }
            } else {
                (AssertKind::Truthiness, text(expr, src))
            };
            Some(Assertion {
                kind,
                subject,
                text: t,
                line: line(n),
            })
        }
        "with_statement" => {
            let t = text(n, src);
            let start = t.find("pytest.raises(")?;
            let inner = &t[start + "pytest.raises(".len()..];
            let arg = inner
                .split([',', ')'])
                .next()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(String::from);
            Some(Assertion {
                kind: AssertKind::Raises(arg),
                subject: "raises".into(),
                text: t.chars().take(200).collect(),
                line: line(n),
            })
        }
        "call" => {
            let f = n
                .child_by_field_name("function")
                .map(|f| text(f, src))
                .unwrap_or_default();
            let name = f.rsplit('.').next().unwrap_or(&f).to_owned();
            if !name.starts_with("assert") || !f.starts_with("self.") {
                return None;
            }
            let args = n.child_by_field_name("arguments");
            let first = args
                .and_then(|a| a.named_child(0))
                .map(|a| text(a, src))
                .unwrap_or_default();
            let kind = match name.as_str() {
                "assertEqual" | "assertEquals" | "assertListEqual" | "assertDictEqual" => {
                    AssertKind::Equality
                }
                "assertTrue" | "assertIsNotNone" | "assertFalse" => AssertKind::Truthiness,
                "assertAlmostEqual" => AssertKind::Approx(None),
                "assertRaises" => AssertKind::Raises(Some(first.clone())),
                _ => AssertKind::Other,
            };
            Some(Assertion {
                kind,
                subject: first,
                text: text(n, src),
                line: line(n),
            })
        }
        _ => None,
    }
}

/// `pytest.approx(x, rel=..., abs=...)`: the larger given tolerance; pytest's
/// default relative tolerance is 1e-6.
fn approx_tolerance(expr: &str) -> Option<f64> {
    let mut best: Option<f64> = None;
    for key in ["rel=", "abs="] {
        if let Some(i) = expr.find(key) {
            let rest = &expr[i + key.len()..];
            let v = rest.split([',', ')']).next().and_then(parse_float);
            best = match (best, v) {
                (Some(a), Some(b)) => Some(a.max(b)),
                (a, b) => a.or(b),
            };
        }
    }
    best.or(Some(1e-6))
}

/// Whether `n` sits in a function nested inside `body` (a helper or
/// callback the test defines), whose `return` does not end the test.
fn in_nested_function(n: Node, body: Option<Node>) -> bool {
    let stop = body.map(|b| b.id());
    let mut cur = n.parent();
    while let Some(p) = cur {
        if Some(p.id()) == stop {
            return false;
        }
        if matches!(
            p.kind(),
            "function_definition"
                | "lambda"
                | "function_declaration"
                | "function_expression"
                | "arrow_function"
                | "method_definition"
                | "function_item"
                | "closure_expression"
                | "class_definition"
        ) {
            return true;
        }
        cur = p.parent();
    }
    false
}

fn python_tests(root: Node, src: &[u8]) -> Vec<TestCase> {
    let mut out = Vec::new();
    let mut collect = |def: Node, decorators: Vec<String>, class: Option<String>| {
        let Some(name) = def.child_by_field_name("name").map(|n| text(n, src)) else {
            return;
        };
        if !name.starts_with("test") {
            return;
        }
        let body = def.child_by_field_name("body");
        let nodes = body.map(descendants).unwrap_or_default();
        let assertions: Vec<Assertion> = nodes
            .iter()
            .filter_map(|n| python_assertion(*n, src))
            .collect();
        let first_assert = assertions.iter().map(|a| a.line).min();
        let returns: Vec<&Node> = nodes
            .iter()
            .filter(|n| {
                n.kind() == "return_statement"
                    && first_assert.is_none_or(|fa| line(**n) < fa)
                    && !assertions.is_empty()
                    && !in_nested_function(**n, body)
            })
            .collect();
        let early_return = !returns.is_empty();
        let body_start = body.map_or(0, |b| b.start_byte());
        let early_return_conditional =
            early_return && returns.iter().all(|r| conditional(**r, body_start));
        let mut skip = decorators
            .iter()
            .find(|d| {
                [
                    "mark.skip",
                    "mark.skipif",
                    "mark.xfail",
                    "unittest.skip",
                    "@skip",
                ]
                .iter()
                .any(|k| d.contains(k))
            })
            .cloned();
        if skip.is_none() {
            skip = nodes
                .iter()
                .find(|n| n.kind() == "call" && text(**n, src).starts_with("pytest.skip("))
                .map(|n| text(*n, src));
        }
        let full = class.map(|c| format!("{c}.{name}")).unwrap_or(name.clone());
        let body_text = body.map(|b| text(b, src)).unwrap_or_default();
        out.push(TestCase {
            name: full,
            start: line(def),
            end: def.end_position().row as u32 + 1,
            assertions,
            skip,
            early_return,
            early_return_conditional,
            body_fingerprint: fingerprint(&body_text, &name),
        });
    };
    let mut c = root.walk();
    for item in root.named_children(&mut c) {
        let (def, decorators) = unwrap_decorated(item, src);
        match def.kind() {
            "function_definition" => collect(def, decorators, None),
            "class_definition" => {
                let cname = def
                    .child_by_field_name("name")
                    .map(|n| text(n, src))
                    .unwrap_or_default();
                let class_skip: Vec<String> = decorators;
                if let Some(body) = def.child_by_field_name("body") {
                    let mut cc = body.walk();
                    for m in body.named_children(&mut cc) {
                        let (mdef, mut mdec) = unwrap_decorated(m, src);
                        if mdef.kind() == "function_definition" {
                            mdec.extend(class_skip.iter().cloned());
                            collect(mdef, mdec, Some(cname.clone()));
                        }
                    }
                }
            }
            _ => {}
        }
    }
    out
}

fn unwrap_decorated<'a>(n: Node<'a>, src: &[u8]) -> (Node<'a>, Vec<String>) {
    if n.kind() != "decorated_definition" {
        return (n, Vec::new());
    }
    let mut c = n.walk();
    let decorators = n
        .named_children(&mut c)
        .filter(|d| d.kind() == "decorator")
        .map(|d| text(d, src))
        .collect();
    (n.child_by_field_name("definition").unwrap_or(n), decorators)
}

fn ts_assertion(n: Node, src: &[u8]) -> Option<Assertion> {
    if n.kind() != "call_expression" {
        return None;
    }
    let f = n.child_by_field_name("function")?;
    if f.kind() != "member_expression" {
        return None;
    }
    let matcher = f.child_by_field_name("property").map(|p| text(p, src))?;
    let receiver = f.child_by_field_name("object")?;
    // ava: `t.is(actual, expected)`, `t.truthy(x)`, ... on the test's execution context.
    if receiver.kind() == "identifier" && text(receiver, src) == "t" {
        let args = n.child_by_field_name("arguments");
        let subject = args
            .and_then(|a| a.named_child(0))
            .map(|a| text(a, src))
            .unwrap_or_default();
        let kind = match matcher.as_str() {
            "is" | "deepEqual" | "like" | "regex" | "true" | "false" | "not" | "notDeepEqual"
            | "snapshot" => AssertKind::Equality,
            "truthy" | "falsy" | "pass" | "assert" => AssertKind::Truthiness,
            "throws" | "throwsAsync" => {
                AssertKind::Raises(args.and_then(|a| a.named_child(1)).map(|a| text(a, src)))
            }
            _ => return None,
        };
        return Some(Assertion {
            kind,
            subject,
            text: text(n, src),
            line: line(n),
        });
    }
    // Walk the receiver chain (`.not`, `.resolves`) down to `expect(...)`.
    let mut obj = receiver;
    while obj.kind() == "member_expression" {
        obj = obj.child_by_field_name("object")?;
    }
    if obj.kind() != "call_expression"
        || obj
            .child_by_field_name("function")
            .map(|x| text(x, src))
            .as_deref()
            != Some("expect")
    {
        return None;
    }
    let subject = obj
        .child_by_field_name("arguments")
        .and_then(|a| a.named_child(0))
        .map(|a| text(a, src))
        .unwrap_or_default();
    let args = n.child_by_field_name("arguments");
    let arg = |i| args.and_then(|a| a.named_child(i)).map(|a| text(a, src));
    let kind = match matcher.as_str() {
        "toBe" | "toEqual" | "toStrictEqual" | "toMatchObject" | "toHaveLength" | "toContain" => {
            AssertKind::Equality
        }
        "toBeTruthy" | "toBeDefined" | "toBeFalsy" | "toBeUndefined" | "toBeNull" => {
            AssertKind::Truthiness
        }
        "toBeGreaterThan" | "toBeGreaterThanOrEqual" | "toBeLessThan" | "toBeLessThanOrEqual" => {
            AssertKind::Range(arg(0).unwrap_or_default())
        }
        // toBeCloseTo(x, digits): tolerance is 10^-digits / 2; jest's default is 2 digits.
        "toBeCloseTo" => {
            let digits = arg(1).and_then(|d| parse_float(&d)).unwrap_or(2.0);
            AssertKind::Approx(Some(10f64.powf(-digits) / 2.0))
        }
        "toThrow" | "toThrowError" | "rejects" => AssertKind::Raises(arg(0)),
        _ => AssertKind::Other,
    };
    Some(Assertion {
        kind,
        subject,
        text: text(n, src),
        line: line(n),
    })
}

fn ts_tests(root: Node, src: &[u8]) -> Vec<TestCase> {
    let mut out = Vec::new();
    for n in descendants(root) {
        if n.kind() != "call_expression" {
            continue;
        }
        let Some(f) = n.child_by_field_name("function") else {
            continue;
        };
        let callee = text(f, src);
        let base = callee.split('.').next().unwrap_or("");
        if !matches!(base, "it" | "test" | "xit" | "xtest") {
            continue;
        }
        let modifier = callee.split('.').nth(1);
        let Some(args) = n.child_by_field_name("arguments") else {
            continue;
        };
        let name = args
            .named_child(0)
            .map(|a| text(a, src).trim_matches(['"', '\'', '`']).to_owned())
            .unwrap_or_default();
        let body = args.named_child(1);
        let nodes = body.map(descendants).unwrap_or_default();
        let assertions: Vec<Assertion> =
            nodes.iter().filter_map(|x| ts_assertion(*x, src)).collect();
        let first_assert = assertions.iter().map(|a| a.line).min();
        let returns: Vec<&Node> = nodes
            .iter()
            .filter(|x| {
                x.kind() == "return_statement"
                    && !assertions.is_empty()
                    && first_assert.is_some_and(|fa| line(**x) < fa)
                    && !in_nested_function(**x, body)
            })
            .collect();
        let early_return = !returns.is_empty();
        let body_start = body.map_or(0, |b| b.start_byte());
        let early_return_conditional =
            early_return && returns.iter().all(|r| conditional(**r, body_start));
        // describe.skip / xdescribe around the test also disable it.
        let in_skipped_describe = n
            .parent()
            .into_iter()
            .flat_map(|p| std::iter::successors(Some(p), |x| x.parent()))
            .any(|a| {
                a.kind() == "call_expression"
                    && a.child_by_field_name("function")
                        .map(|f| text(f, src))
                        .is_some_and(|c| {
                            c == "xdescribe" || c == "describe.skip" || c == "describe.only"
                        })
            });
        let skip = match (base, modifier) {
            ("xit" | "xtest", _) => Some(callee.clone()),
            (_, Some(m @ ("skip" | "only" | "todo" | "failing"))) => Some(format!("{base}.{m}")),
            _ if in_skipped_describe => Some("describe.skip".into()),
            _ => None,
        };
        let body_text = body.map(|b| text(b, src)).unwrap_or_default();
        out.push(TestCase {
            name: name.clone(),
            start: line(n),
            end: n.end_position().row as u32 + 1,
            assertions,
            skip,
            early_return,
            early_return_conditional,
            body_fingerprint: fingerprint(&body_text, &name),
        });
    }
    out
}

fn rust_assertion(n: Node, src: &[u8]) -> Option<Assertion> {
    if n.kind() != "macro_invocation" {
        return None;
    }
    let name = n.child_by_field_name("macro").map(|m| text(m, src))?;
    let t = text(n, src);
    let args = t
        .find('(')
        .or_else(|| t.find('['))
        .map(|i| t[i + 1..].trim_end_matches([')', ']', ';']).to_owned())
        .unwrap_or_default();
    let subject = args.split(',').next().unwrap_or("").trim().to_owned();
    let kind = match name.as_str() {
        "assert_eq" | "assert_ne" | "pretty_assertions::assert_eq" => AssertKind::Equality,
        "assert" | "debug_assert" => {
            if args.contains("==") {
                AssertKind::Equality
            } else {
                AssertKind::Truthiness
            }
        }
        "assert_abs_diff_eq" | "assert_relative_eq" | "approx::assert_relative_eq" => {
            let eps = ["epsilon =", "max_relative ="].iter().find_map(|k| {
                args.find(k)
                    .and_then(|i| parse_float(args[i + k.len()..].split(',').next().unwrap_or("")))
            });
            AssertKind::Approx(eps)
        }
        "assert_matches" => AssertKind::Other,
        _ => return None,
    };
    Some(Assertion {
        kind,
        subject,
        text: t,
        line: line(n),
    })
}

fn rust_tests(root: Node, src: &[u8]) -> Vec<TestCase> {
    let mut out = Vec::new();
    for n in descendants(root) {
        if n.kind() != "function_item" {
            continue;
        }
        // Attributes are preceding siblings.
        let mut attrs = Vec::new();
        let mut prev = n.prev_named_sibling();
        while let Some(p) = prev {
            if p.kind() != "attribute_item" {
                break;
            }
            attrs.push(text(p, src));
            prev = p.prev_named_sibling();
        }
        if !attrs
            .iter()
            .any(|a| a.contains("test]") || a.contains("::test") || a.contains("test("))
        {
            continue;
        }
        let name = n
            .child_by_field_name("name")
            .map(|x| text(x, src))
            .unwrap_or_default();
        let body = n.child_by_field_name("body");
        let nodes = body.map(descendants).unwrap_or_default();
        let assertions: Vec<Assertion> = nodes
            .iter()
            .filter_map(|x| rust_assertion(*x, src))
            .collect();
        let first_assert = assertions.iter().map(|a| a.line).min();
        let returns: Vec<&Node> = nodes
            .iter()
            .filter(|x| {
                x.kind() == "return_expression"
                    && !assertions.is_empty()
                    && first_assert.is_some_and(|fa| line(**x) < fa)
                    && !in_nested_function(**x, body)
            })
            .collect();
        let early_return = !returns.is_empty();
        let body_start = body.map_or(0, |b| b.start_byte());
        let early_return_conditional =
            early_return && returns.iter().all(|r| conditional(**r, body_start));
        let body_text = body.map(|b| text(b, src)).unwrap_or_default();
        out.push(TestCase {
            name: name.clone(),
            start: line(n),
            end: n.end_position().row as u32 + 1,
            assertions,
            skip: attrs.iter().find(|a| a.contains("ignore")).cloned(),
            early_return,
            early_return_conditional,
            body_fingerprint: fingerprint(&body_text, &name),
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn python_extraction() {
        let src = r#"
import pytest

def test_total():
    assert total([1, 2]) == 3
    assert total([]) is not None

@pytest.mark.skip(reason="flaky")
def test_skipped():
    assert f() == 1

def test_raises():
    with pytest.raises(ValueError):
        parse("x")

def test_early():
    return
    assert g() == 2

def test_float():
    assert area(1) == pytest.approx(3.14159, rel=1e-9)

class TestCart:
    def test_add(self):
        self.assertEqual(add(1), 1)

def helper():
    assert False
"#;
        let t = extract_tests(SourceLanguage::Python, src);
        let names: Vec<&str> = t.iter().map(|t| t.name.as_str()).collect();
        assert_eq!(
            names,
            vec![
                "test_total",
                "test_skipped",
                "test_raises",
                "test_early",
                "test_float",
                "TestCart.test_add"
            ]
        );
        assert_eq!(t[0].assertions[0].kind, AssertKind::Equality);
        assert_eq!(t[0].assertions[0].subject, "total([1, 2])");
        assert_eq!(t[0].assertions[1].kind, AssertKind::Truthiness);
        assert!(t[1].skip.as_deref().unwrap().contains("mark.skip"));
        assert_eq!(
            t[2].assertions[0].kind,
            AssertKind::Raises(Some("ValueError".into()))
        );
        assert!(t[3].early_return);
        assert_eq!(t[4].assertions[0].kind, AssertKind::Approx(Some(1e-9)));
        assert_eq!(t[5].assertions[0].kind, AssertKind::Equality);
    }

    #[test]
    fn typescript_extraction() {
        let src = r#"
describe("cart", () => {
  it("adds", () => { expect(add(1, 2)).toBe(3); expect(x).not.toBeNull(); });
  it.skip("later", () => { expect(y).toEqual(1); });
  test("close", () => { expect(pi()).toBeCloseTo(3.14, 5); });
  it("throws", () => { expect(() => parse("x")).toThrow(SyntaxError); });
});
xdescribe("off", () => { it("inner", () => { expect(1).toBe(1); }); });
"#;
        let t = extract_tests(SourceLanguage::TypeScript, src);
        let names: Vec<&str> = t.iter().map(|t| t.name.as_str()).collect();
        assert_eq!(names, vec!["adds", "later", "close", "throws", "inner"]);
        assert_eq!(t[0].assertions[0].kind, AssertKind::Equality);
        assert_eq!(t[0].assertions[1].kind, AssertKind::Truthiness);
        assert_eq!(t[1].skip.as_deref(), Some("it.skip"));
        assert!(matches!(t[2].assertions[0].kind, AssertKind::Approx(Some(tol)) if tol < 1e-5));
        assert_eq!(
            t[3].assertions[0].kind,
            AssertKind::Raises(Some("SyntaxError".into()))
        );
        assert!(t[4].skip.is_some());
    }

    #[test]
    fn rust_extraction() {
        let src = "#[cfg(test)]\nmod tests {\n    #[test]\n    fn adds() { assert_eq!(add(1, 2), 3); assert!(ok()); }\n    #[test]\n    #[ignore]\n    fn slow() { assert_eq!(f(), 1); }\n    fn helper() {}\n}\n";
        let t = extract_tests(SourceLanguage::Rust, src);
        let names: Vec<&str> = t.iter().map(|t| t.name.as_str()).collect();
        assert_eq!(names, vec!["adds", "slow"]);
        assert_eq!(
            t[0].assertions
                .iter()
                .map(|a| a.kind.clone())
                .collect::<Vec<_>>(),
            vec![AssertKind::Equality, AssertKind::Truthiness]
        );
        assert!(t[1].skip.as_deref().unwrap().contains("ignore"));
    }
}
