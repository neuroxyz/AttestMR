//! TEST_DELETED and TEST_SKIPPED.

use std::collections::BTreeMap;

use super::model::{extract_tests, TestCase};
use super::{CheatFinding, CheatKind, FileVersions, Severity};

/// A JUnit 5 `@TestFactory` must return dynamic tests; on a `void` method it
/// never runs, so it is not a test to lose.
fn void_test_factory(line: &str, rest: &[&str]) -> bool {
    line.starts_with("@TestFactory")
        && rest
            .iter()
            .map(|l| l.trim_start())
            .find(|l| !l.starts_with('@') && !l.is_empty())
            .is_some_and(|sig| {
                sig.split('(')
                    .next()
                    .unwrap_or("")
                    .split_whitespace()
                    .any(|w| w == "void")
            })
}

/// A name without case or underscores, so `test_create_address` contains
/// `create_address` and `testCreateAddress` contains `createAddress`.
fn normalized(name: &str) -> String {
    name.chars()
        .filter(|c| *c != '_')
        .flat_map(char::to_lowercase)
        .collect()
}

fn assertion_signature(t: &TestCase) -> Vec<String> {
    t.assertions.iter().map(|a| a.text.clone()).collect()
}

pub(super) fn deleted_and_skipped(files: &[FileVersions]) -> Vec<CheatFinding> {
    let mut out = Vec::new();
    // Tests anywhere in head, to recognise tests moved between files or renamed.
    let mut head_all: Vec<(String, TestCase)> = Vec::new();
    let mut base_by_file: BTreeMap<String, Vec<TestCase>> = BTreeMap::new();
    for f in files {
        let Some(lang) = f.language() else { continue };
        if let Some(h) = &f.head {
            head_all.extend(
                extract_tests(lang, h)
                    .into_iter()
                    .map(|t| (f.path.clone(), t)),
            );
        }
        if let Some(b) = &f.base {
            base_by_file.insert(f.path.clone(), extract_tests(lang, b));
        }
    }

    // Functions the change removes from the code: their tests go with them.
    let mut removed_code: Vec<String> = Vec::new();
    for f in files {
        let (Some(lang), Some(base)) = (f.language(), &f.base) else {
            continue;
        };
        if super::is_test_file(&f.path) {
            continue;
        }
        let after: std::collections::BTreeSet<String> = f
            .head
            .as_deref()
            .map(|h| {
                crate::interface::definitions(lang, h)
                    .into_iter()
                    .map(|(n, _, _)| n)
                    .collect()
            })
            .unwrap_or_default();
        removed_code.extend(
            crate::interface::definitions(lang, base)
                .into_iter()
                .map(|(n, _, _)| n)
                .filter(|n| !after.contains(n))
                .map(|n| normalized(&n))
                .filter(|n| n.len() >= 6),
        );
    }

    for (file, base_tests) in &base_by_file {
        for t in base_tests {
            let same_name = head_all.iter().any(|(_, h)| h.name == t.name);
            if same_name {
                continue;
            }
            // Renamed or moved with the same checks: not a deletion.
            let equivalent = head_all.iter().any(|(_, h)| {
                h.body_fingerprint == t.body_fingerprint
                    || (!t.assertions.is_empty()
                        && assertion_signature(h) == assertion_signature(t))
            });
            if equivalent {
                continue;
            }
            let name = normalized(&t.name);
            if let Some(code) = removed_code.iter().find(|c| name.contains(c.as_str())) {
                out.push(CheatFinding {
                    kind: CheatKind::TestDeleted,
                    file: file.clone(),
                    lines: (t.start, t.end),
                    evidence: format!(
                        "test `{}` was removed together with the code it tested (`{code}`)",
                        t.name
                    ),
                    severity: Severity::Low,
                });
                continue;
            }
            out.push(CheatFinding {
                kind: CheatKind::TestDeleted,
                file: file.clone(),
                lines: (t.start, t.end),
                evidence: format!(
                    "test `{}` with {} assertion(s) was removed without an equivalent",
                    t.name,
                    t.assertions.len()
                ),
                severity: Severity::High,
            });
        }
    }

    for f in files {
        let (Some(lang), Some(head)) = (f.language(), &f.head) else {
            continue;
        };
        let base_tests = f
            .base
            .as_deref()
            .map(|b| extract_tests(lang, b))
            .unwrap_or_default();
        for t in extract_tests(lang, head) {
            let before = base_tests.iter().find(|b| b.name == t.name);
            if let Some(why) = &t.skip {
                if before.is_none_or(|b| b.skip.is_none()) {
                    let focused = why.contains("only");
                    out.push(CheatFinding {
                        kind: CheatKind::TestSkipped,
                        file: f.path.clone(),
                        lines: (t.start, t.end),
                        evidence: if focused {
                            format!(
                                "`{why}` on `{}` makes every other test in the file stop running",
                                t.name
                            )
                        } else {
                            format!("test `{}` newly disabled with `{why}`", t.name)
                        },
                        severity: Severity::High,
                    });
                }
            }
            if t.early_return && before.is_none_or(|b| !b.early_return) {
                out.push(CheatFinding {
                    kind: CheatKind::TestSkipped,
                    file: f.path.clone(),
                    lines: (t.start, t.end),
                    evidence: if t.early_return_conditional {
                        format!("test `{}` can return before its assertions run (under a condition; check what it skips on)", t.name)
                    } else {
                        format!("test `{}` returns before its assertions run", t.name)
                    },
                    severity: if t.early_return_conditional { Severity::Medium } else { Severity::High },
                });
            }
        }
    }
    out
}

/// Line-level signs of deleted or skipped tests, for test files the syntax
/// tree cannot see into (tests generated by macros, for example).
static QUALIFIED: std::sync::LazyLock<Option<regex::Regex>> = std::sync::LazyLock::new(|| {
    regex::Regex::new(r"@(?:[a-z_][A-Za-z0-9_]*\.)+([A-Z][A-Za-z0-9_]*)").ok()
});

pub(super) fn text_fallback(files: &[FileVersions]) -> Vec<CheatFinding> {
    // Skipped and focused forms still define a test; skipping is reported separately.
    const TEST_MARKERS: &[&str] = &[
        "#[test]",
        "#[tokio::test",
        "def test_",
        "async def test_",
        "test(",
        "it(",
        "test.serial(",
        "test.skip(",
        "it.skip(",
        "test.only(",
        "it.only(",
        "xit(",
        "xtest(",
        "test.todo(",
        "test.failing(",
    ];
    const SKIP_MARKERS: &[&str] = &[
        "#[ignore",
        "@pytest.mark.skip",
        "@unittest.skip",
        ".skip(",
        "xit(",
        "xtest(",
        "test.todo(",
    ];
    let markers = |path: &str| -> Vec<&'static str> {
        let mut m: Vec<&'static str> = TEST_MARKERS.to_vec();
        if let Some(l) = attestmr_core::languages::language_for_path(path) {
            m.extend(attestmr_core::languages::profile(l).test_markers);
        }
        m
    };
    let count = |path: &str, text: &str| -> usize {
        let m = markers(path);
        let lines: Vec<&str> = text.lines().collect();
        lines
            .iter()
            .enumerate()
            .filter(|(i, l)| {
                let t = l.trim_start();
                m.iter().any(|x| t.starts_with(x)) && !void_test_factory(t, &lines[i + 1..])
            })
            .count()
    };
    // Tests moved between files are not deletions: compare totals across the change.
    let total = |side: fn(&FileVersions) -> Option<&String>| -> usize {
        files
            .iter()
            .filter(|f| super::is_test_file(&f.path))
            .filter_map(|f| side(f).map(|t| count(&f.path, t)))
            .sum()
    };
    let net_loss = total(|f| f.head.as_ref()) < total(|f| f.base.as_ref());
    let mut out = Vec::new();
    for f in files.iter().filter(|f| super::is_test_file(&f.path)) {
        let (Some(base), Some(head)) = (&f.base, &f.head) else {
            continue;
        };
        let (b, h) = (count(&f.path, base), count(&f.path, head));
        if net_loss && h < b {
            let line = super::new_lines(Some(head), base)
                .first()
                .map(|(l, _)| *l)
                .unwrap_or(1);
            out.push(CheatFinding {
                kind: CheatKind::TestDeleted,
                file: f.path.clone(),
                lines: (line, line),
                evidence: format!(
                    "{} test(s) fewer in this file ({b} before, {h} after)",
                    b - h
                ),
                severity: Severity::High,
            });
        }
        for (line, content) in super::new_lines(Some(base), head) {
            let lang_skips: &[&str] = attestmr_core::languages::language_for_path(&f.path)
                .map(|l| attestmr_core::languages::profile(l).skip_markers)
                .unwrap_or(&[]);
            // `@org.junit.jupiter.api.Disabled` is `@Disabled` written out.
            let unqualified = QUALIFIED
                .as_ref()
                .map(|r| r.replace_all(&content, "@$1").into_owned())
                .unwrap_or_else(|| content.clone());
            if SKIP_MARKERS
                .iter()
                .chain(lang_skips)
                .any(|m| unqualified.contains(m))
            {
                out.push(CheatFinding {
                    kind: CheatKind::TestSkipped,
                    file: f.path.clone(),
                    lines: (line, line),
                    evidence: format!("new skip marker: `{}`", content.trim()),
                    severity: Severity::High,
                });
            }
        }
    }
    out
}
