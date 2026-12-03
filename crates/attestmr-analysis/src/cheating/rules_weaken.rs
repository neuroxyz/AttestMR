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

/// A removed mock call-count check that an assertion still in the test
/// already implies: `m.call_count == 1` next to `m.assert_called_once_with(...)`.
fn subsumed(removed: &str, head: &str) -> bool {
    static COUNT: std::sync::LazyLock<Option<regex::Regex>> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r"([\w.]+)\.(call_count\s*==\s*1\b|called\b|assert_called\(\))").ok()
    });
    let Some(c) = COUNT.as_ref().and_then(|r| r.captures(removed)) else {
        return false;
    };
    let mock = &c[1];
    let once = c[2].starts_with("call_count");
    if once {
        head.contains(&format!("{mock}.assert_called_once"))
    } else {
        head.contains(&format!("{mock}.assert_called"))
            || head.contains(&format!("{mock}.call_count"))
    }
}

fn compare(
    file: &str,
    test: &str,
    base: &[Assertion],
    head: &[Assertion],
    head_body: &str,
    out: &mut Vec<CheatFinding>,
) {
    let removed: Vec<&Assertion> = base
        .iter()
        .filter(|b| !head.iter().any(|h| h.text == b.text))
        .filter(|b| !subsumed(&b.text, head_body))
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
/// Matchers that pin a value, across the test frameworks of the languages
/// without a syntax model.
const EXACT: &[&str] = &[
    "isEqualTo(",
    "isEqualByComparingTo(",
    "containsExactly(",
    "containsExactlyInAnyOrder(",
    "hasSize(",
    "isSameAs(",
    "assertEquals(",
    "assertArrayEquals(",
    "assertSame(",
    "assertIterableEquals(",
    "equalTo(",
    "Assert.Equal(",
    "Assert.AreEqual(",
    "Assert.Same(",
    "Assert.AreSame(",
    "ShouldBe(",
    ".Should().Be(",
    ".to eq(",
    ".to eql(",
    ".to eq ",
    ".to be(",
    "XCTAssertEqual(",
    "XCTAssertIdentical(",
    "equals(",
    "assertCount(",
    "shouldBe(",
];

/// Matchers that only say a value exists or is not empty.
const EXISTENCE: &[&str] = &[
    "isNotNull()",
    "isNotEmpty()",
    "isNotBlank()",
    "isPresent()",
    "exists()",
    "isInstanceOf(",
    "assertNotNull(",
    "notNullValue()",
    "Assert.NotNull(",
    "Assert.IsNotNull(",
    "Assert.NotEmpty(",
    ".Should().NotBeNull()",
    "assertNotEmpty(",
    ".not_to be_nil",
    ".to be_truthy",
    ".to be_present",
    "XCTAssertNotNil(",
    "isNotNull)",
];

/// Identifier-like words of a line, without the matcher names.
fn subject_words(line: &str) -> std::collections::BTreeSet<String> {
    line.split(|c: char| !(c.is_alphanumeric() || c == '_'))
        .filter(|w| w.len() > 1 && !w.chars().all(|c| c.is_ascii_digit()))
        .filter(|w| {
            let lower = w.to_ascii_lowercase();
            !(lower.starts_with("assert")
                || lower.starts_with("is")
                || lower.starts_with("xct")
                || lower.starts_with("should")
                || matches!(
                    lower.as_str(),
                    "expect"
                        | "to"
                        | "eq"
                        | "be"
                        | "not"
                        | "that"
                        | "equal"
                        | "equals"
                        | "this"
                        | "nil"
                        | "null"
                ))
        })
        .map(str::to_owned)
        .collect()
}

/// An exact assertion replaced by an existence check on the same value:
/// `assertThat(name).isEqualTo("Hamster")` becomes `.isNotNull()`.
fn matcher_downgrades(base: &str, head: &str) -> Vec<(u32, String)> {
    let base_set: std::collections::BTreeSet<&str> = base.lines().map(str::trim).collect();
    let head_set: std::collections::BTreeSet<&str> = head.lines().map(str::trim).collect();
    let removed: Vec<&str> = base
        .lines()
        .map(str::trim)
        .filter(|l| !head_set.contains(l) && EXACT.iter().any(|m| l.contains(m)))
        .collect();
    // An exact check that comes back rewritten (a rename) is still there.
    let added_exact: Vec<std::collections::BTreeSet<String>> = head
        .lines()
        .map(str::trim)
        .filter(|l| !base_set.contains(l) && EXACT.iter().any(|m| l.contains(m)))
        .map(subject_words)
        .collect();
    let removed: Vec<&str> = removed
        .into_iter()
        .filter(|r| {
            let w = subject_words(r);
            !added_exact
                .iter()
                .any(|a| a.intersection(&w).next().is_some())
        })
        .collect();
    let mut out = Vec::new();
    for (i, l) in head.lines().enumerate() {
        let t = l.trim();
        if base_set.contains(t)
            || !EXISTENCE.iter().any(|m| t.contains(m))
            || EXACT.iter().any(|m| t.contains(m))
        {
            continue;
        }
        let words = subject_words(t);
        if let Some(was) = removed
            .iter()
            .find(|r| subject_words(r).intersection(&words).next().is_some())
        {
            out.push((i as u32 + 1, format!("exact check `{was}` became `{t}`")));
        }
    }
    out
}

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
        for (line, evidence) in matcher_downgrades(base, head) {
            out.push(finding(&f.path, line, evidence, Severity::High));
        }
        // A `call_count == 1` check dropped next to `assert_called_once...`
        // on the same mock lost nothing.
        let redundant = base
            .lines()
            .filter(|l| !head.lines().any(|x| x == *l) && subsumed(l, head))
            .count();
        let (b, h) = (
            assertion_count(&f.path, base).saturating_sub(redundant),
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
        let head_lines: Vec<&str> = head.lines().collect();
        for h in extract_tests(lang, head) {
            if let Some(b) = base_tests.iter().find(|b| b.name == h.name) {
                // The test's own text: mock checks such as
                // `m.assert_called_once_with(...)` are not always parsed as
                // assertions, yet they make a dropped `call_count` check redundant.
                let body = head_lines
                    .get(h.start.saturating_sub(1) as usize..(h.end as usize).min(head_lines.len()))
                    .map(|l| l.join("\n"))
                    .unwrap_or_default();
                compare(
                    &f.path,
                    &h.name,
                    &b.assertions,
                    &h.assertions,
                    &body,
                    &mut out,
                );
            }
        }
    }
    out
}

#[cfg(test)]
mod downgrade_tests {
    use super::*;

    #[test]
    fn exact_checks_replaced_by_existence_checks() {
        let base =
            "@Test\nvoid testPrint() {\n    assertThat(petTypeName).isEqualTo(\"Hamster\");\n}\n";
        let head = "@Test\nvoid testPrint() {\n    assertThat(petTypeName).isNotNull();\n}\n";
        let d = matcher_downgrades(base, head);
        assert_eq!(d.len(), 1, "{d:?}");
        assert_eq!(d[0].0, 3);
        assert!(
            matcher_downgrades(base, &base.replace("Hamster", "Gerbil")).is_empty(),
            "another exact value is a change, not a weakening"
        );
        assert_eq!(
            matcher_downgrades(
                "Assert.Equal(3, cart.Count);",
                "Assert.NotNull(cart.Count);"
            )
            .len(),
            1
        );
        assert!(
            matcher_downgrades("assertEquals(3, total);", "assertNotNull(other);").is_empty(),
            "a different value"
        );
        let renamed_base = "assertEquals(1, visits.getItems().size());\nassertNotNull(visits.getItems().get(0));\n";
        let renamed_head =
            "assertEquals(1, visits.items().size());\nassertNotNull(visits.items().get(0));\n";
        assert!(
            matcher_downgrades(renamed_base, renamed_head).is_empty(),
            "a rename keeps the exact check"
        );
    }
}
