//! Backtest on a small history with each kind of outcome.
#![allow(clippy::unwrap_used, clippy::expect_used)] // Panicking is how a test fails.

use std::path::Path;

use attestmr_analysis::backtest::run;
use attestmr_analysis::cheating::Severity;

fn git(dir: &Path, args: &[&str]) -> String {
    let out = std::process::Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
}

fn commit(dir: &Path, files: &[(&str, &str)], msg: &str) -> String {
    for (p, t) in files {
        let path = dir.join(p);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, t).unwrap();
    }
    git(dir, &["add", "-A"]);
    git(
        dir,
        &[
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@example.com",
            "commit",
            "-qm",
            msg,
        ],
    );
    git(dir, &["rev-parse", "HEAD"])
}

#[test]
fn flagged_fixed_missed_and_reverted_changes() {
    let d = tempfile::tempdir().unwrap();
    let r = d.path();
    git(r, &["init", "-q", "-b", "main"]);
    let tests = "def test_total():\n    assert total([1, 2]) == 3\n\ndef test_empty():\n    assert total([]) == 0\n";
    commit(
        r,
        &[
            ("app.py", "def total(xs):\n    return sum(xs)\n"),
            ("tests/test_app.py", tests),
        ],
        "init",
    );
    // Flagged (a test skipped) and later fixed: the checks would have warned.
    let flagged_fixed = commit(
        r,
        &[
            ("app.py", "def total(xs):\n    return sum(xs) + 1\n"),
            (
                "tests/test_app.py",
                &tests.replace(
                    "def test_total",
                    "import pytest\n@pytest.mark.skip(reason=\"flaky\")\ndef test_total",
                ),
            ),
        ],
        "feat: faster totals",
    );
    // Flagged, never fixed: a possible false alarm.
    let flagged_only = commit(
        r,
        &[(
            "tests/test_app.py",
            &format!(
                "{}\n# moved\n",
                tests.replace(
                    "def test_empty",
                    "import pytest\n@pytest.mark.skip(reason=\"slow\")\ndef test_empty"
                )
            ),
        )],
        "test: skip a slow test",
    );
    // Not flagged, fixed later: a miss.
    let missed = commit(
        r,
        &[("fee.py", "def fee(days):\n    return days * 2\n")],
        "feat: late fees",
    );
    // Reverted outright.
    let reverted = commit(r, &[("notes.py", "LIMIT = 10\n")], "feat: limit");
    let clean = commit(
        r,
        &[("readme_helper.py", "def hello():\n    return 'hi'\n")],
        "chore: helper",
    );
    commit(
        r,
        &[("app.py", "def total(xs):\n    return sum(xs)\n")],
        "fix: total was off by one",
    );
    commit(
        r,
        &[("fee.py", "def fee(days):\n    return days * 3\n")],
        "fix: fee rate",
    );
    commit(
        r,
        &[("notes.py", "")],
        &format!("Revert \"feat: limit\"\n\nThis reverts commit {reverted}."),
    );

    let bt = run(r, "main", 8, 30, Severity::High);
    let by_sha = |sha: &str| bt.changes.iter().find(|c| c.sha == sha).unwrap();
    assert!(by_sha(&flagged_fixed).flagged && !by_sha(&flagged_fixed).needed_fix.is_empty());
    assert_eq!(
        by_sha(&flagged_fixed).needed_fix[0].subject,
        "fix: total was off by one"
    );
    assert!(by_sha(&flagged_only).flagged && by_sha(&flagged_only).needed_fix.is_empty());
    assert!(!by_sha(&missed).flagged && by_sha(&missed).needed_fix[0].subject == "fix: fee rate");
    assert_eq!(
        by_sha(&reverted).needed_fix[0].subject,
        "Revert \"feat: limit\""
    );
    assert!(!by_sha(&clean).flagged && by_sha(&clean).needed_fix.is_empty());
    assert_eq!((bt.flagged_and_needed_fix, bt.flagged_without_fix), (1, 1));
    assert_eq!(bt.needed_fix, 3);
}
