//! Failing test names out of test runner output, so that reruns can tell a
//! flaky test (fails in some runs, passes in others) from a broken one
//! (fails in every run), even when both are in the same command.

use std::collections::BTreeSet;
use std::sync::LazyLock;

use regex::Regex;

/// One pattern per runner; group 1 is the test's name.
const PATTERNS: &[&str] = &[
    // pytest short summary
    r"(?m)^FAILED (\S+::\S+)",
    // go test
    r"(?m)^\s*--- FAIL: (\S+)",
    // cargo test
    r"(?m)^test (\S+) \.\.\. FAILED",
    // Maven Surefire (JUnit 4 and 5)
    r"(?m)^\[ERROR\]\s+(\S+?)(?:\s+--)?\s+Time elapsed.*<<< (?:FAILURE|ERROR)!",
    // Gradle
    r"(?m)^(\S+ > .+?) FAILED$",
    // Jest
    r"(?m)^\s*● (.+? › .+)$",
    // Vitest
    r"(?m)^\s*(?:FAIL|×)\s+(\S+ > .+?)(?:\s+\d+ms)?$",
    // PHPUnit
    r"(?m)^\d+\) (\S+::\S+)",
    // dotnet test
    r"(?m)^\s*Failed (\S+) \[",
    // RSpec
    r"(?m)^rspec (\./\S+)",
    // XCTest
    r"(?m)^Test Case '(.+?)' failed",
    // dart / flutter test
    r"(?m)-\d+: (.+?) \[E\]$",
];

static COMPILED: LazyLock<Vec<Regex>> =
    LazyLock::new(|| PATTERNS.iter().filter_map(|p| Regex::new(p).ok()).collect());

/// Names of the tests the output reports as failed.
pub fn failed_tests(output: &str) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    for re in COMPILED.iter() {
        for c in re.captures_iter(output) {
            if let Some(m) = c.get(1) {
                out.insert(m.as_str().trim().to_owned());
            }
        }
    }
    out
}

/// Given the failing tests of each run (`None` when a run failed without
/// naming any test), the tests that failed in some runs but not all, and
/// whether every failure is of that kind.
pub fn classify(runs: &[Option<BTreeSet<String>>]) -> (Vec<String>, bool) {
    let failing: Vec<&BTreeSet<String>> = runs.iter().flatten().collect();
    if failing.is_empty() {
        return (Vec::new(), false);
    }
    let all: BTreeSet<&String> = failing.iter().flat_map(|s| s.iter()).collect();
    // A run that failed but named nothing, or a test failing every time,
    // is a real failure.
    let unnamed = runs
        .iter()
        .any(|r| r.as_ref().is_some_and(|s| s.is_empty()));
    let mut flaky = Vec::new();
    let mut real = unnamed;
    for t in all {
        if runs
            .iter()
            .all(|r| r.as_ref().is_some_and(|s| s.contains(t)))
        {
            real = true;
        } else {
            flaky.push(t.clone());
        }
    }
    (flaky, !real)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn set(v: &[&str]) -> Option<BTreeSet<String>> {
        Some(v.iter().map(|s| s.to_string()).collect())
    }

    #[test]
    fn names_from_each_runner() {
        let cases = [
            (
                "FAILED tests/test_a.py::test_x - assert 1 == 2\n",
                "tests/test_a.py::test_x",
            ),
            ("--- FAIL: TestTotal (0.00s)\n", "TestTotal"),
            ("test cart::tests::sums ... FAILED\n", "cart::tests::sums"),
            (
                "[ERROR] com.shop.CartTest.sums -- Time elapsed: 0.01 s <<< FAILURE!\n",
                "com.shop.CartTest.sums",
            ),
            ("CartTest > sums() FAILED\n", "CartTest > sums()"),
            ("  ● Cart › sums items\n", "Cart › sums items"),
            (
                "1) Tests\\CartTest::testSums\n",
                "Tests\\CartTest::testSums",
            ),
            (
                "  Failed Shop.Tests.CartTest.Sums [3 ms]\n",
                "Shop.Tests.CartTest.Sums",
            ),
            (
                "rspec ./spec/cart_spec.rb:12 # Cart sums\n",
                "./spec/cart_spec.rb:12",
            ),
            (
                "Test Case '-[ShopTests.CartTests testSums]' failed (0.01 seconds).\n",
                "-[ShopTests.CartTests testSums]",
            ),
            ("00:01 +3 -1: cart sums items [E]\n", "cart sums items"),
        ];
        for (out, name) in cases {
            assert_eq!(failed_tests(out), [name.to_owned()].into(), "{out}");
        }
    }

    #[test]
    fn flaky_and_real_failures_are_told_apart() {
        // Different tests fail in each run: both flaky, nothing real.
        assert_eq!(
            classify(&[set(&["a"]), set(&["b"]), None]),
            (vec!["a".into(), "b".into()], true)
        );
        // "a" fails every time: real; "b" is flaky.
        assert_eq!(
            classify(&[set(&["a", "b"]), set(&["a"]), set(&["a"])]),
            (vec!["b".into()], false)
        );
        // A failure that names no test cannot be judged.
        assert_eq!(classify(&[set(&[]), None, None]), (vec![], false));
    }
}
