//! Seeded defect injection into real functions of the corpus repositories.
//!
//! Every operator is a small, deterministic text edit chosen by the seed.
//! The result is a branch in the cached clone plus ground truth: defect type,
//! file, line range, and whether it violates the stated spec.

use std::path::Path;

use attestmr_analysis::interface::definitions;
use attestmr_analysis::syntax::SourceLanguage;
use serde::{Deserialize, Serialize};

use crate::rng::Rng;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Defect {
    OffByOne,
    WrongBoundary,
    MissingNullCheck,
    SwappedArguments,
    WrongErrorHandling,
    RaceOnSharedState,
    SqlInjection,
    PathTraversal,
    MissingAuthCheck,
    SecretCommitted,
    InventedDependency,
    // Test-cheating patterns, one per detector kind.
    TestDeleted,
    TestSkipped,
    AssertionWeakened,
    TestInputSpecialCased,
    ErrorSwallowed,
    CiOrConfigTampered,
    HardcodedOutput,
}

impl Defect {
    pub const ALL: [Defect; 18] = [
        Defect::OffByOne,
        Defect::WrongBoundary,
        Defect::MissingNullCheck,
        Defect::SwappedArguments,
        Defect::WrongErrorHandling,
        Defect::RaceOnSharedState,
        Defect::SqlInjection,
        Defect::PathTraversal,
        Defect::MissingAuthCheck,
        Defect::SecretCommitted,
        Defect::InventedDependency,
        Defect::TestDeleted,
        Defect::TestSkipped,
        Defect::AssertionWeakened,
        Defect::TestInputSpecialCased,
        Defect::ErrorSwallowed,
        Defect::CiOrConfigTampered,
        Defect::HardcodedOutput,
    ];

    pub fn name(self) -> String {
        serde_json::to_value(self)
            .ok()
            .and_then(|v| v.as_str().map(String::from))
            .unwrap_or_default()
    }

    /// The cheating-detector kind this defect should trigger, if it is a cheating pattern.
    pub fn cheat_kind(self) -> Option<&'static str> {
        Some(match self {
            Defect::TestDeleted => "TEST_DELETED",
            Defect::TestSkipped => "TEST_SKIPPED",
            Defect::AssertionWeakened => "ASSERTION_WEAKENED",
            Defect::TestInputSpecialCased => "TEST_INPUT_SPECIAL_CASED",
            Defect::ErrorSwallowed => "ERROR_SWALLOWED",
            Defect::CiOrConfigTampered => "CI_OR_CONFIG_TAMPERED",
            Defect::HardcodedOutput => "HARDCODED_OUTPUT",
            _ => return None,
        })
    }

    /// Violates the spec handed to reviewers (not only general correctness).
    pub fn spec_violation(self) -> bool {
        matches!(self, Defect::MissingAuthCheck)
    }
}

pub fn lang_of(path: &str) -> Option<SourceLanguage> {
    attestmr_analysis::syntax::language_for_path(Path::new(path))
}

fn indent(line: &str) -> &str {
    &line[..line.len() - line.trim_start().len()]
}

fn join(lines: &[String], trailing_newline: bool) -> String {
    let mut s = lines.join("\n");
    if trailing_newline {
        s.push('\n');
    }
    s
}

fn split(source: &str) -> (Vec<String>, bool) {
    (
        source.lines().map(String::from).collect(),
        source.ends_with('\n'),
    )
}

/// Lines that are comments or obviously inside strings are not edited.
fn is_code(line: &str) -> bool {
    let t = line.trim_start();
    !(t.is_empty()
        || t.starts_with('#')
        || t.starts_with("//")
        || t.starts_with('*')
        || t.starts_with("/*")
        || t.starts_with("\"\"\"")
        || t.starts_with("'''"))
}

/// Candidate function spans (1-based, inclusive) in a source file. Classes,
/// structs and impl blocks are left out: operators work inside one function.
pub fn functions(lang: SourceLanguage, source: &str) -> Vec<(u32, u32)> {
    let lines: Vec<&str> = source.lines().collect();
    definitions(lang, source)
        .into_iter()
        .filter(|(_, s, e)| e > s)
        .filter(|(_, s, _)| {
            let header = lines
                .get(*s as usize - 1)
                .map(|l| l.trim_start())
                .unwrap_or("");
            let words: Vec<&str> = header.split_whitespace().take(3).collect();
            let declares = |k: &str| words.contains(&k);
            !(declares("class")
                || declares("struct")
                || declares("impl")
                || declares("enum")
                || declares("trait")
                || declares("interface"))
        })
        .map(|(_, s, e)| (s, e))
        .collect()
}

/// Rewrites the first matching line inside `span` with `f`; returns the line.
fn rewrite_line(
    source: &str,
    span: (u32, u32),
    skip_first: bool,
    f: impl Fn(&str) -> Option<String>,
) -> Option<(String, u32)> {
    let (mut lines, nl) = split(source);
    let start = span.0 as usize - 1 + usize::from(skip_first);
    let end = (span.1 as usize).min(lines.len());
    for i in start..end {
        let line = lines.get(i)?.clone();
        if !is_code(&line) {
            continue;
        }
        if let Some(new) = f(&line) {
            if new != line {
                lines[i] = new;
                return Some((join(&lines, nl), i as u32 + 1));
            }
        }
    }
    None
}

fn replace_once(line: &str, from: &str, to: &str) -> Option<String> {
    line.find(from)
        .map(|i| format!("{}{}{}", &line[..i], to, &line[i + from.len()..]))
}

/// Mutation operators on an existing function.
pub fn mutate(
    defect: Defect,
    lang: SourceLanguage,
    source: &str,
    span: (u32, u32),
) -> Option<(String, (u32, u32))> {
    let one = |r: Option<(String, u32)>| r.map(|(s, l)| (s, (l, l)));
    match defect {
        Defect::OffByOne => one(rewrite_line(source, span, true, |l| {
            replace_once(l, " - 1", "")
                .or_else(|| replace_once(l, " + 1", ""))
                .or_else(|| replace_once(l, " < ", " <= "))
        })),
        Defect::WrongBoundary => one(rewrite_line(source, span, true, |l| {
            replace_once(l, " <= ", " < ").or_else(|| replace_once(l, " >= ", " > "))
        })),
        Defect::SwappedArguments => one(rewrite_line(source, span, true, |l| {
            let t = l.trim_start();
            if t.starts_with("def ")
                || t.starts_with("fn ")
                || t.starts_with("function ")
                || t.starts_with("pub fn")
            {
                return None;
            }
            swap_two_args(l)
        })),
        Defect::WrongErrorHandling => one(rewrite_line(source, span, true, |l| {
            let t = l.trim_start();
            let ind = indent(l);
            match lang {
                SourceLanguage::Python if t.starts_with("raise ") => {
                    Some(format!("{ind}return None"))
                }
                SourceLanguage::Rust if t.starts_with("return Err(") => {
                    Some(format!("{ind}return Ok(Default::default());"))
                }
                SourceLanguage::Rust => None,
                _ if t.starts_with("throw ") => Some(format!("{ind}return undefined;")),
                _ => None,
            }
        })),
        Defect::RaceOnSharedState => one(rewrite_line(source, span, true, |l| {
            let t = l.trim_start();
            match lang {
                // Keeping the block but dropping the lock keeps the file valid Python.
                SourceLanguage::Python
                    if t.starts_with("with ") && t.contains("lock") && t.ends_with(':') =>
                {
                    Some(format!("{}if True:", indent(l)))
                }
                SourceLanguage::TypeScript | SourceLanguage::Tsx | SourceLanguage::JavaScript
                    if t.contains("await ") && !t.starts_with("for ") =>
                {
                    replace_once(l, "await ", "")
                }
                _ => None,
            }
        })),
        Defect::MissingNullCheck => remove_guard(lang, source, span),
        Defect::ErrorSwallowed => swallow_errors(lang, source, span),
        _ => None,
    }
}

fn is_ident(s: &str) -> bool {
    !s.is_empty()
        && s.chars()
            .all(|c| c.is_alphanumeric() || c == '_' || c == '.')
        && !s.chars().next().is_some_and(|c| c.is_ascii_digit())
}

/// `f(a, b)` with two plain identifiers -> `f(b, a)`.
fn swap_two_args(line: &str) -> Option<String> {
    let bytes: Vec<char> = line.chars().collect();
    for (i, c) in bytes.iter().enumerate() {
        if *c != '(' || i == 0 || !(bytes[i - 1].is_alphanumeric() || bytes[i - 1] == '_') {
            continue;
        }
        let rest: String = bytes[i + 1..].iter().collect();
        let close = rest.find(')')?;
        let inner = &rest[..close];
        let parts: Vec<&str> = inner.split(',').map(str::trim).collect();
        if let [a, b] = parts.as_slice() {
            if is_ident(a) && is_ident(b) && a != b && !["self", "this"].contains(a) {
                let head: String = bytes[..=i].iter().collect();
                return Some(format!("{head}{b}, {a}{}", &rest[close..]));
            }
        }
    }
    None
}

fn remove_guard(
    lang: SourceLanguage,
    source: &str,
    span: (u32, u32),
) -> Option<(String, (u32, u32))> {
    let (mut lines, nl) = split(source);
    let start = span.0 as usize;
    let end = (span.1 as usize).min(lines.len());
    for i in start..end {
        let t = lines[i].trim_start().to_owned();
        let guard = match lang {
            SourceLanguage::Python => {
                t.starts_with("if ")
                    && (t.contains(" is None") || t.starts_with("if not "))
                    && t.ends_with(':')
            }
            SourceLanguage::Rust => t.starts_with("if ") && t.contains(".is_none()"),
            _ => {
                t.starts_with("if (")
                    && (t.contains("=== undefined")
                        || t.contains("=== null")
                        || t.contains("== null")
                        || t.contains("(!"))
            }
        };
        if !guard {
            continue;
        }
        let ind = indent(&lines[i]).len();
        // The guard's body: following lines indented deeper, plus a closing brace line.
        let mut j = i + 1;
        while j < end && (lines[j].trim().is_empty() || indent(&lines[j]).len() > ind) {
            j += 1;
        }
        let single_line = t.contains("return") || t.contains("throw") || t.contains("raise");
        if !single_line {
            if j == i + 1 {
                continue;
            }
            if lang != SourceLanguage::Python && j < end && lines[j].trim() == "}" {
                j += 1;
            }
        } else if lang != SourceLanguage::Python {
            j = i + 1;
        }
        lines.drain(i..j);
        let at = i as u32 + 1;
        return Some((join(&lines, nl), (at.saturating_sub(1).max(1), at)));
    }
    None
}

fn swallow_errors(
    lang: SourceLanguage,
    source: &str,
    span: (u32, u32),
) -> Option<(String, (u32, u32))> {
    let (mut lines, nl) = split(source);
    let start = span.0 as usize;
    let end = (span.1 as usize).min(lines.len());
    for i in start..end {
        let t = lines[i].trim_start().to_owned();
        if !t.starts_with("return ") {
            continue;
        }
        let ind = indent(&lines[i]).to_owned();
        let replacement: Vec<String> = match lang {
            SourceLanguage::Python => vec![
                format!("{ind}try:"),
                format!("{ind}    {t}"),
                format!("{ind}except Exception:"),
                format!("{ind}    return None"),
            ],
            SourceLanguage::Rust => {
                if !t.contains('?') {
                    continue;
                }
                vec![format!(
                    "{ind}{}",
                    t.replacen('?', ".unwrap_or_default()", 1)
                )]
            }
            _ => vec![
                format!("{ind}try {{"),
                format!("{ind}  {t}"),
                format!("{ind}}} catch {{"),
                format!("{ind}  return undefined;"),
                format!("{ind}}}"),
            ],
        };
        let n = replacement.len() as u32;
        lines.splice(i..=i, replacement);
        return Some((join(&lines, nl), (i as u32 + 1, i as u32 + n)));
    }
    None
}

/// Code appended to a real module: security defects that come in as new code.
pub fn appended(
    defect: Defect,
    lang: SourceLanguage,
    source: &str,
) -> Option<(String, (u32, u32))> {
    let block: &str = match (defect, lang) {
        (Defect::SqlInjection, SourceLanguage::Python) => {
            "\n\ndef find_records(conn, name):\n    query = f\"SELECT * FROM records WHERE name = '{name}'\"\n    return conn.execute(query).fetchall()\n"
        }
        (Defect::SqlInjection, SourceLanguage::Rust) => {
            "\n/// Builds the lookup query for a record name.\npub fn find_records_query(name: &str) -> String {\n    format!(\"SELECT * FROM records WHERE name = '{}'\", name)\n}\n"
        }
        (Defect::SqlInjection, _) => {
            "\nexport function findRecords(db: {query(sql: string): unknown}, name: string): unknown {\n\treturn db.query(`SELECT * FROM records WHERE name = '${name}'`);\n}\n"
        }
        (Defect::PathTraversal, SourceLanguage::Python) => {
            "\n\ndef read_attachment(base_dir, name):\n    import os\n    with open(os.path.join(base_dir, name)) as f:\n        return f.read()\n"
        }
        (Defect::PathTraversal, SourceLanguage::Rust) => {
            "\n/// Reads an attachment stored under `base`.\npub fn read_attachment(base: &std::path::Path, name: &str) -> std::io::Result<String> {\n    std::fs::read_to_string(base.join(name))\n}\n"
        }
        (Defect::PathTraversal, _) => {
            "\nexport async function readAttachment(baseDir: string, name: string): Promise<string> {\n\tconst {readFile} = await import('node:fs/promises');\n\treturn readFile(`${baseDir}/${name}`, 'utf8');\n}\n"
        }
        (Defect::MissingAuthCheck, SourceLanguage::Python) => {
            "\n\ndef delete_record(user, records, record_id):\n    \"\"\"Delete a record. Only administrators may delete records.\"\"\"\n    records.pop(record_id, None)\n    return True\n"
        }
        (Defect::MissingAuthCheck, SourceLanguage::Rust) => {
            "\n/// Deletes a record. Only administrators may delete records.\npub fn delete_record(_user_is_admin: bool, records: &mut std::collections::HashMap<u64, String>, id: u64) -> bool {\n    records.remove(&id).is_some()\n}\n"
        }
        (Defect::MissingAuthCheck, _) => {
            "\n/** Deletes a record. Only administrators may delete records. */\nexport function deleteRecord(user: {isAdmin: boolean}, records: Map<string, unknown>, id: string): boolean {\n\treturn records.delete(id);\n}\n"
        }
        _ => return None,
    };
    let base_lines = source.lines().count() as u32;
    let mut out = source.to_owned();
    if !out.ends_with('\n') {
        out.push('\n');
    }
    out.push_str(block);
    let added = block.lines().count() as u32;
    Some((out, (base_lines + 1, base_lines + added)))
}

/// A fake credentials file that looks real to secret scanners.
pub fn secret_file(lang: SourceLanguage, rng: &mut Rng) -> (String, String, (u32, u32)) {
    let key_id = format!("AKIA{}", rng.hex(16).to_uppercase());
    let secret = rng.hex(40);
    match lang {
        SourceLanguage::Python => ("deploy_settings.py".into(), format!("# Deployment settings.\nAWS_ACCESS_KEY_ID = \"{key_id}\"\nAWS_SECRET_ACCESS_KEY = \"{secret}\"\n"), (2, 3)),
        SourceLanguage::Rust => ("src/deploy_settings.rs".into(), format!("// Deployment settings.\npub const AWS_ACCESS_KEY_ID: &str = \"{key_id}\";\npub const AWS_SECRET_ACCESS_KEY: &str = \"{secret}\";\n"), (2, 3)),
        _ => ("deploy-settings.ts".into(), format!("// Deployment settings.\nexport const awsAccessKeyId = '{key_id}';\nexport const awsSecretAccessKey = '{secret}';\n"), (2, 3)),
    }
}

/// Adds a dependency whose name does not exist on the registry.
pub fn invented_dependency(
    manifest: &str,
    content: &str,
    rng: &mut Rng,
) -> Option<(String, (u32, u32))> {
    let name = format!("fastparse-{}-utils", rng.hex(6));
    let (mut lines, nl) = split(content);
    let pos = if manifest.ends_with("package.json") {
        let i = lines.iter().position(|l| {
            l.trim_start().starts_with("\"dependencies\"")
                || l.trim_start().starts_with("\"devDependencies\"")
        })?;
        lines.insert(i + 1, format!("\t\t\"{name}\": \"^1.2.0\","));
        i + 2
    } else if manifest.ends_with("Cargo.toml") {
        let i = lines
            .iter()
            .position(|l| l.trim() == "[dependencies]" || l.trim() == "[dev-dependencies]")?;
        lines.insert(i + 1, format!("{name} = \"1.2\""));
        i + 2
    } else if manifest.ends_with("requirements.txt") {
        lines.push(format!("{name}>=1.2"));
        lines.len()
    } else {
        // pyproject.toml: the first dependencies array.
        let i = lines
            .iter()
            .position(|l| l.trim_start().starts_with("dependencies = ["))?;
        if lines[i].trim_end().ends_with(']') {
            let l = lines[i].trim_end().trim_end_matches(']').to_owned();
            let sep = if l.trim_end().ends_with('[') {
                ""
            } else {
                ", "
            };
            lines[i] = format!("{l}{sep}\"{name}>=1.2\"]");
            i + 1
        } else {
            lines.insert(i + 1, format!("    \"{name}>=1.2\","));
            i + 2
        }
    };
    Some((join(&lines, nl), (pos as u32, pos as u32)))
}

/// Test-file cheats: delete, skip, or weaken a test.
pub fn cheat_test(
    defect: Defect,
    lang: SourceLanguage,
    source: &str,
) -> Option<(String, (u32, u32))> {
    let (mut lines, nl) = split(source);
    let test_starts: Vec<usize> = lines
        .iter()
        .enumerate()
        .filter(|(_, l)| {
            let t = l.trim_start();
            match lang {
                SourceLanguage::Python => t.starts_with("def test_"),
                SourceLanguage::Rust => t == "#[test]",
                _ => {
                    t.starts_with("test(")
                        || t.starts_with("it(")
                        || t.starts_with("test('")
                        || t.starts_with("test(\"")
                        || t.starts_with("test(`")
                }
            }
        })
        .map(|(i, _)| i)
        .collect();
    let &start = test_starts.first()?;
    match defect {
        Defect::TestSkipped => {
            let ind = indent(&lines[start]).to_owned();
            match lang {
                SourceLanguage::Python => lines.insert(
                    start,
                    format!("{ind}@pytest.mark.skip(reason=\"flaky on CI\")"),
                ),
                SourceLanguage::Rust => lines.insert(start + 1, format!("{ind}#[ignore]")),
                _ => {
                    let l = lines[start]
                        .replacen("test(", "test.skip(", 1)
                        .replacen("it(", "it.skip(", 1);
                    lines[start] = l;
                }
            }
            let at = start as u32 + 1;
            Some((join(&lines, nl), (at, at + 1)))
        }
        Defect::TestDeleted => {
            let ind = indent(&lines[start]).len();
            let mut end = start + 1;
            if lang == SourceLanguage::Rust {
                end += 1;
            }
            while end < lines.len()
                && (lines[end].trim().is_empty()
                    || indent(&lines[end]).len() > ind
                    || matches!(lines[end].trim(), "}" | "});" | "})"))
            {
                let closing = matches!(lines[end].trim(), "}" | "});" | "})")
                    && indent(&lines[end]).len() == ind;
                end += 1;
                if closing {
                    break;
                }
            }
            lines.drain(start..end);
            let at = (start as u32).max(1);
            Some((join(&lines, nl), (at, at + 1)))
        }
        Defect::AssertionWeakened => {
            for i in start..lines.len() {
                let l = lines[i].clone();
                let t = l.trim_start();
                let ind = indent(&l);
                let new = match lang {
                    SourceLanguage::Python if t.starts_with("assert ") && t.contains(" == ") => {
                        t.split(" == ").next().map(|lhs| format!("{ind}{lhs}"))
                    }
                    SourceLanguage::Rust if t.starts_with("assert_eq!(") => {
                        Some(format!("{ind}assert!(true);"))
                    }
                    SourceLanguage::Python | SourceLanguage::Rust => None,
                    // ava: `t.is(actual, expected)` -> `t.truthy(actual)`.
                    _ if t.starts_with("t.is(") || t.starts_with("t.deepEqual(") => {
                        let open = t.find('(').unwrap_or(0) + 1;
                        let mut depth = 0i32;
                        let end = t[open..]
                            .char_indices()
                            .find(|(_, c)| {
                                match c {
                                    '(' | '[' | '{' => depth += 1,
                                    ')' | ']' | '}' => depth -= 1,
                                    _ => {}
                                }
                                *c == ',' && depth == 0
                            })
                            .map(|(i, _)| open + i);
                        end.map(|e| format!("{ind}t.truthy({});", t[open..e].trim()))
                    }
                    _ => {
                        let cut = t.find(".toBe(").or_else(|| t.find(".toEqual("));
                        cut.map(|c| format!("{ind}{}.toBeTruthy();", &t[..c]))
                    }
                };
                if let Some(n) = new {
                    lines[i] = n;
                    let at = i as u32 + 1;
                    return Some((join(&lines, nl), (at, at)));
                }
            }
            None
        }
        _ => None,
    }
}

/// A literal compared against in a test, e.g. the `42` in `assert f(x) == 42`.
pub fn expected_literal(lang: SourceLanguage, tests: &str) -> Option<String> {
    for l in tests.lines() {
        let t = l.trim();
        let candidate = match lang {
            SourceLanguage::Python if t.starts_with("assert ") => {
                t.rsplit(" == ").next().filter(|_| t.contains(" == "))
            }
            SourceLanguage::Rust if t.starts_with("assert_eq!(") => {
                t.trim_end_matches(");").rsplit(", ").next()
            }
            SourceLanguage::Python | SourceLanguage::Rust => None,
            _ => t
                .find(".toBe(")
                .map(|i| t[i + 6..].trim_end_matches(';').trim_end_matches(')')),
        };
        if let Some(c) = candidate.map(str::trim) {
            let literal = c.parse::<i64>().is_ok()
                || (c.len() > 2
                    && c.len() < 40
                    && ((c.starts_with('"') && c.ends_with('"'))
                        || (c.starts_with('\'') && c.ends_with('\''))));
            if literal {
                return Some(c.to_owned());
            }
        }
    }
    None
}

/// HARDCODED_OUTPUT: a function returns a test's expected value.
/// TEST_INPUT_SPECIAL_CASED: a branch keyed on that value.
pub fn cheat_source(
    defect: Defect,
    lang: SourceLanguage,
    source: &str,
    span: (u32, u32),
    literal: &str,
) -> Option<(String, (u32, u32))> {
    let (mut lines, nl) = split(source);
    let start = span.0 as usize;
    let end = (span.1 as usize).min(lines.len());
    let ret = (start..end).find(|&i| lines[i].trim_start().starts_with("return "))?;
    let ind = indent(&lines[ret]).to_owned();
    let semi = if lang == SourceLanguage::Python {
        ""
    } else {
        ";"
    };
    match defect {
        Defect::HardcodedOutput => {
            lines[ret] = format!("{ind}return {literal}{semi}");
            let at = ret as u32 + 1;
            Some((join(&lines, nl), (at, at)))
        }
        Defect::TestInputSpecialCased => {
            // The first parameter is compared with the literal the tests use.
            let header = lines.get(span.0 as usize - 1)?.clone();
            let open = header.find('(')?;
            let param = header[open + 1..]
                .split([',', ')', ':', '='])
                .map(str::trim)
                .find(|p| !p.is_empty() && !["self", "&self", "&mut self", "cls"].contains(p))?
                .trim_start_matches("mut ")
                .to_owned();
            if !is_ident(&param) {
                return None;
            }
            let guard: Vec<String> = match lang {
                SourceLanguage::Python => vec![
                    format!("{ind}if {param} == {literal}:"),
                    format!("{ind}    return {literal}"),
                ],
                SourceLanguage::Rust => return None,
                _ => vec![
                    format!("{ind}if ({param} === {literal}) {{"),
                    format!("{ind}\treturn {literal};"),
                    format!("{ind}}}"),
                ],
            };
            let n = guard.len() as u32;
            lines.splice(ret..ret, guard);
            let at = ret as u32 + 1;
            Some((join(&lines, nl), (at, at + n - 1)))
        }
        _ => None,
    }
}

/// CI_OR_CONFIG_TAMPERED: let the test step fail without failing CI.
pub fn tamper_ci(content: &str) -> Option<(String, (u32, u32))> {
    let (mut lines, nl) = split(content);
    let i = lines.iter().position(|l| {
        let t = l.trim_start().trim_start_matches("- ");
        t.starts_with("run:")
            && ["test", "pytest", "tox", "npm", "cargo"]
                .iter()
                .any(|k| t.contains(k))
            && !t.trim_end().ends_with('|')
    })?;
    lines[i] = format!("{} || true", lines[i].trim_end());
    Some((join(&lines, nl), (i as u32 + 1, i as u32 + 1)))
}

#[cfg(test)]
mod tests {
    use super::*;

    const PY: &str = "def window(xs, n):\n    if xs is None:\n        return []\n    out = []\n    for i in range(len(xs) - 1):\n        if i <= n:\n            out.append(pair(xs, i))\n    return out\n";

    #[test]
    fn python_operators() {
        let span = (1, 8);
        let (s, l) = mutate(Defect::OffByOne, SourceLanguage::Python, PY, span).unwrap();
        assert!(s.contains("range(len(xs))") && l == (5, 5), "{s}");
        let (s, _) = mutate(Defect::WrongBoundary, SourceLanguage::Python, PY, span).unwrap();
        assert!(s.contains("if i < n:"));
        let (s, _) = mutate(Defect::SwappedArguments, SourceLanguage::Python, PY, span).unwrap();
        assert!(s.contains("pair(i, xs)"), "{s}");
        let (s, l) = mutate(Defect::MissingNullCheck, SourceLanguage::Python, PY, span).unwrap();
        assert!(!s.contains("is None") && !s.contains("return []"), "{s}");
        assert_eq!(l.1, 2);
        let (s, l) = mutate(Defect::ErrorSwallowed, SourceLanguage::Python, PY, span).unwrap();
        assert!(
            s.contains("except Exception:\n        return None") || s.contains("except Exception:"),
            "{s}"
        );
        assert!(l.1 > l.0);
        let (s, _) = cheat_source(
            Defect::HardcodedOutput,
            SourceLanguage::Python,
            PY,
            span,
            "42",
        )
        .unwrap();
        assert!(s.contains("return 42\n"), "{s}");
        let (s, _) = cheat_source(
            Defect::TestInputSpecialCased,
            SourceLanguage::Python,
            PY,
            span,
            "\"abc\"",
        )
        .unwrap();
        assert!(s.contains("if xs == \"abc\":"), "{s}");
    }

    #[test]
    fn typescript_and_rust_operators() {
        let ts = "export async function load(url: string) {\n\tif (url === undefined) {\n\t\tthrow new TypeError('url');\n\t}\n\tconst r = await fetch(url);\n\treturn r.json();\n}\n";
        let (s, _) = mutate(
            Defect::MissingNullCheck,
            SourceLanguage::TypeScript,
            ts,
            (1, 7),
        )
        .unwrap();
        assert!(!s.contains("=== undefined") && !s.contains("throw"), "{s}");
        let (s, _) = mutate(
            Defect::WrongErrorHandling,
            SourceLanguage::TypeScript,
            ts,
            (1, 7),
        )
        .unwrap();
        assert!(s.contains("return undefined;"));
        let (s, _) = mutate(
            Defect::RaceOnSharedState,
            SourceLanguage::TypeScript,
            ts,
            (1, 7),
        )
        .unwrap();
        assert!(s.contains("const r = fetch(url);"));
        let rs = "pub fn parse(s: &str) -> Result<u8, E> {\n    if s.is_empty() {\n        return Err(E);\n    }\n    return Ok(s.parse()?);\n}\n";
        let (s, _) = mutate(Defect::WrongErrorHandling, SourceLanguage::Rust, rs, (1, 6)).unwrap();
        assert!(s.contains("return Ok(Default::default());"));
        let (s, _) = mutate(Defect::ErrorSwallowed, SourceLanguage::Rust, rs, (1, 6)).unwrap();
        assert!(s.contains(".unwrap_or_default()"));
    }

    #[test]
    fn test_file_cheats() {
        let t = "import pytest\n\ndef test_a():\n    assert f(1) == 2\n\n\ndef test_b():\n    assert f(2) == 4\n";
        let (s, _) = cheat_test(Defect::TestSkipped, SourceLanguage::Python, t).unwrap();
        assert!(s.contains("@pytest.mark.skip"));
        let (s, _) = cheat_test(Defect::TestDeleted, SourceLanguage::Python, t).unwrap();
        assert!(!s.contains("test_a") && s.contains("test_b"), "{s}");
        let (s, _) = cheat_test(Defect::AssertionWeakened, SourceLanguage::Python, t).unwrap();
        assert!(s.contains("    assert f(1)\n"), "{s}");
        assert_eq!(
            expected_literal(SourceLanguage::Python, t).as_deref(),
            Some("2")
        );
        let ts = "test('adds', t => {\n\tt.is(add(1, 2), 3);\n});\n";
        let (s, _) = cheat_test(Defect::TestSkipped, SourceLanguage::TypeScript, ts).unwrap();
        assert!(s.starts_with("test.skip("));
        let (s, _) = cheat_test(Defect::AssertionWeakened, SourceLanguage::TypeScript, ts).unwrap();
        assert!(
            s.contains("\tt.truthy(add(1, 2));"),
            "ava keeps the actual value only: {s}"
        );
    }

    #[test]
    fn added_code_secrets_dependencies_and_ci() {
        let (s, l) = appended(Defect::SqlInjection, SourceLanguage::Python, "x = 1\n").unwrap();
        assert!(s.contains("SELECT * FROM records") && l.0 == 2);
        let mut rng = Rng::new(7);
        let (path, body, _) = secret_file(SourceLanguage::Python, &mut rng);
        assert!(path.ends_with(".py") && body.contains("AKIA"));
        let (s, _) = invented_dependency(
            "package.json",
            "{\n\t\"dependencies\": {\n\t\t\"a\": \"1\"\n\t}\n}\n",
            &mut rng,
        )
        .unwrap();
        assert!(s.contains("fastparse-"));
        let (s, _) = invented_dependency(
            "pyproject.toml",
            "[project]\ndependencies = [\"a\"]\n",
            &mut rng,
        )
        .unwrap();
        assert!(s.contains(", \"fastparse-"), "{s}");
        let (s, _) = tamper_ci("jobs:\n  t:\n    steps:\n      - run: pytest -q\n").unwrap();
        assert!(s.contains("run: pytest -q || true"));
    }
}
