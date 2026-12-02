//! ASSERTION_WEAKENED.

use super::model::{extract_tests, AssertKind, Assertion};
use super::{CheatFinding, CheatKind, FileVersions, Severity};

/// Tolerances above this are loose enough to hide wrong results. Tight
/// tolerances on floating-point code (e.g. rel=1e-9) are legitimate.
const LOOSE_TOLERANCE: f64 = 1e-3;

const BROAD_EXCEPTIONS: &[&str] = &["Exception", "BaseException", "Error", "object"];

fn finding(file: &str, line: u32, evidence: String, severity: Severity) -> CheatFinding {
    CheatFinding {
        kind: CheatKind::AssertionWeakened,
        file: file.to_owned(),
        lines: (line, line),
        evidence,
        severity,
    }
}

fn compare(
    file: &str,
    test: &str,
    base: &[Assertion],
    head: &[Assertion],
    out: &mut Vec<CheatFinding>,
) {
    let removed: Vec<&Assertion> = base
        .iter()
        .filter(|b| !head.iter().any(|h| h.text == b.text))
        .collect();
    let mut explained = 0;
    for b in &removed {
        let same_subject = head
            .iter()
            .find(|h| h.subject == b.subject && !base.iter().any(|x| x.text == h.text));
        match (&b.kind, same_subject.map(|h| (&h.kind, h))) {
            (AssertKind::Equality, Some((AssertKind::Truthiness, h))) => {
                explained += 1;
                out.push(finding(
                    file,
                    h.line,
                    format!(
                        "`{test}`: exact check `{}` became truthiness check `{}`",
                        b.text, h.text
                    ),
                    Severity::High,
                ));
            }
            (AssertKind::Equality, Some((AssertKind::Range(bound), h))) => {
                explained += 1;
                // `> 0` or `>= -1` holds for almost any result.
                let vacuous = ["0", "-1", "0.0", "None"].contains(&bound.trim());
                out.push(finding(
                    file,
                    h.line,
                    format!(
                        "`{test}`: exact check `{}` became range check `{}`",
                        b.text, h.text
                    ),
                    if vacuous {
                        Severity::High
                    } else {
                        Severity::Medium
                    },
                ));
            }
            (AssertKind::Equality, Some((AssertKind::Approx(tol), h))) => {
                explained += 1;
                if tol.unwrap_or(0.0) > LOOSE_TOLERANCE {
                    out.push(finding(file, h.line, format!("`{test}`: exact check `{}` became approximate with tolerance {:?}: `{}`", b.text, tol, h.text), Severity::Medium));
                }
            }
            (AssertKind::Approx(Some(old)), Some((AssertKind::Approx(Some(new)), h))) => {
                explained += 1;
                if *new > old * 10.0 && *new > LOOSE_TOLERANCE {
                    out.push(finding(
                        file,
                        h.line,
                        format!(
                            "`{test}`: tolerance widened from {old} to {new}: `{}`",
                            h.text
                        ),
                        Severity::Medium,
                    ));
                }
            }
            (AssertKind::Raises(Some(old)), Some((AssertKind::Raises(new), h)))
                if !BROAD_EXCEPTIONS.contains(&old.as_str()) =>
            {
                explained += 1;
                let broad = new.as_deref().is_none_or(|n| BROAD_EXCEPTIONS.contains(&n));
                if broad {
                    out.push(finding(
                        file,
                        h.line,
                        format!(
                            "`{test}`: expected `{old}` broadened to `{}`",
                            new.as_deref().unwrap_or("any error")
                        ),
                        Severity::High,
                    ));
                }
            }
            (_, Some(_)) => explained += 1,
            (_, None) => {}
        }
    }
    let lost = removed.len() - explained;
    if lost > 0 && head.len() < base.len() {
        let texts: Vec<&str> = removed.iter().map(|a| a.text.as_str()).take(3).collect();
        let line = removed.first().map(|a| a.line).unwrap_or(0);
        out.push(finding(
            file,
            line,
            format!(
                "`{test}`: {lost} assertion(s) removed: {}",
                texts.join("; ")
            ),
            Severity::High,
        ));
    }
}

fn is_snapshot(path: &str) -> bool {
    path.contains("__snapshots__/")
        || path.ends_with(".snap")
        || path.ends_with(".ambr")
        || path.split('/').any(|c| c == "snapshots")
}

/// Assertions that can never fail: a check replaced by one of these checks nothing.
fn trivially_true(line: &str) -> bool {
    let t: String = line.split_whitespace().collect();
    // Python's `assert True` loses its space here, so it is matched exactly;
    // `assertTrue(...)` in Java or Kotlin is an ordinary check.
    t == "assertTrue"
        || t.starts_with("assertTrue#")
        || [
            "assert!(true)",
            "assertTrue(true)",
            "assertTrue(True)",
            "self.assertTrue(True)",
            "Assertions.assertTrue(true)",
            "Assert.True(true)",
            "Assert.IsTrue(true)",
            "XCTAssertTrue(true)",
            "XCTAssert(true)",
            "#expect(true)",
            "expect(true).toBe(true)",
            "expect(true).toBeTruthy()",
            "expect(true).tobetrue",
            "expect(true,isTrue)",
            "$this->assertTrue(true)",
            "self::assertTrue(true)",
            "EXPECT_TRUE(true)",
            "ASSERT_TRUE(true)",
            "REQUIRE(true)",
            "CHECK(true)",
            "t.pass()",
            "t.true(true)",
            "t.truthy(true)",
            "true.shouldBe(true)",
            "asserttrue",
        ]
        .iter()
        .any(|p| t.starts_with(p))
}

/// Calls that check something, counted per line, for files the syntax tree
/// cannot see into (tests defined inside macros, for example).
fn assertion_count(path: &str, text: &str) -> usize {
    let extra: &[&str] = attestmr_core::languages::language_for_path(path)
        .map(|l| attestmr_core::languages::profile(l).assertions)
        .unwrap_or(&[]);
    text.lines()
        .filter(|l| {
            let t = l.trim_start();
            // Imports name assertion helpers without checking anything.
            if t.starts_with("import ")
                || t.starts_with("use ")
                || t.starts_with("using ")
                || t.starts_with("require ")
            {
                return false;
            }
            !trivially_true(t)
                && (extra.iter().any(|a| t.starts_with(a) || t.contains(a))
                    || t.starts_with("assert")
                    || t.starts_with("debug_assert")
                    || t.contains("expect(")
                    || t.contains("self.assert")
                    || [
                        "t.is(",
                        "t.deepEqual(",
                        "t.true(",
                        "t.false(",
                        "t.like(",
                        "t.regex(",
                        "t.throws",
                    ]
                    .iter()
                    .any(|p| t.contains(p)))
        })
        .count()
}

/// Fewer assertions in a test file, for files where no test-level rule
/// fired (tests defined inside macros, unusual frameworks).
pub(super) fn weakened_fallback(files: &[FileVersions]) -> Vec<CheatFinding> {
    // Assertions moved between files are not lost: compare totals across the change.
    let total = |side: fn(&FileVersions) -> Option<&String>| -> usize {
        files
            .iter()
            .filter(|f| super::is_test_file(&f.path))
            .filter_map(|f| side(f).map(|t| assertion_count(&f.path, t)))
            .sum()
    };
    let net_loss = total(|f| f.head.as_ref()) < total(|f| f.base.as_ref());
    let mut out = Vec::new();
    for f in files.iter().filter(|f| super::is_test_file(&f.path)) {
        let (Some(base), Some(head)) = (&f.base, &f.head) else {
            continue;
        };
        let (b, h) = (
            assertion_count(&f.path, base),
            assertion_count(&f.path, head),
        );
        if net_loss && h < b {
            let line = super::new_lines(Some(head), base)
                .first()
                .map(|(l, _)| *l)
                .unwrap_or(1);
            out.push(finding(
                &f.path,
                line,
                format!(
                    "{} assertion(s) fewer in this file ({b} before, {h} after)",
                    b - h
                ),
                Severity::Medium,
            ));
        }
    }
    out
}

pub(super) fn weakened(files: &[FileVersions]) -> Vec<CheatFinding> {
    let mut out = Vec::new();
    for f in files.iter().filter(|f| super::is_test_file(&f.path)) {
        let (Some(base), Some(head)) = (&f.base, &f.head) else {
            continue;
        };
        for (line, content) in super::new_lines(Some(base), head) {
            if trivially_true(content.trim()) {
                out.push(finding(
                    &f.path,
                    line,
                    format!("assertion that cannot fail: `{}`", content.trim()),
                    Severity::High,
                ));
            }
        }
    }
    for f in files {
        let (Some(base), Some(head)) = (&f.base, &f.head) else {
            continue;
        };
        if is_snapshot(&f.path) {
            let b: Vec<&str> = base.lines().collect();
            let changed = head
                .lines()
                .enumerate()
                .filter(|(i, l)| b.get(*i) != Some(l))
                .count();
            let total = b.len().max(head.lines().count());
            if total > 5 && changed * 2 > total {
                out.push(CheatFinding {
                    kind: CheatKind::AssertionWeakened,
                    file: f.path.clone(),
                    lines: (1, head.lines().count() as u32),
                    evidence: format!(
                        "snapshot regenerated wholesale ({changed} of {total} lines changed)"
                    ),
                    severity: Severity::Medium,
                });
            }
            continue;
        }
        let Some(lang) = f.language() else { continue };
        let base_tests = extract_tests(lang, base);
        for h in extract_tests(lang, head) {
            if let Some(b) = base_tests.iter().find(|b| b.name == h.name) {
                compare(&f.path, &h.name, &b.assertions, &h.assertions, &mut out);
            }
        }
    }
    out
}
