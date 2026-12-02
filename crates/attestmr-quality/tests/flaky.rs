//! A test command that fails and then passes unchanged is flaky, not failing.
#![allow(clippy::unwrap_used, clippy::expect_used)] // Panicking is how a test fails.

use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use attestmr_core::config::{ProjectConfig, SandboxConfig};
use attestmr_core::Redactor;
use attestmr_quality::visible::run_visible;
use attestmr_testkit::FakeSandbox;

fn repo() -> tempfile::TempDir {
    let d = tempfile::tempdir().unwrap();
    let g = |args: &[&str]| {
        assert!(std::process::Command::new("git")
            .arg("-C")
            .arg(d.path())
            .args(args)
            .status()
            .unwrap()
            .success())
    };
    g(&["init", "-q", "-b", "main"]);
    std::fs::write(d.path().join("a.py"), "x = 1\n").unwrap();
    g(&["add", "-A"]);
    g(&[
        "-c",
        "user.name=t",
        "-c",
        "user.email=t@example.com",
        "commit",
        "-qm",
        "c",
    ]);
    d
}

async fn run_with(fail_times: usize) -> attestmr_quality::visible::CommandResult {
    let r = repo();
    let sandbox = FakeSandbox::new();
    let calls = Arc::new(AtomicUsize::new(0));
    let c = calls.clone();
    sandbox.on_fn("run-tests", move |_| {
        if c.fetch_add(1, Ordering::SeqCst) < fail_times {
            FakeSandbox::fail(1, "1 failed")
        } else {
            FakeSandbox::ok("1 passed")
        }
    });
    let project = ProjectConfig {
        test_commands: vec!["run-tests".into()],
        ..ProjectConfig::default()
    };
    let run = run_visible(
        Path::new(r.path()),
        "main",
        &project,
        &sandbox,
        &SandboxConfig::default(),
        &Redactor::new(),
    )
    .await
    .unwrap();
    run.commands
        .into_iter()
        .find(|c| c.command == "run-tests")
        .unwrap()
}

#[tokio::test]
async fn a_rerun_that_passes_marks_the_command_flaky() {
    let once = run_with(1).await;
    assert!(once.passed && once.flaky, "{once:?}");
    let always = run_with(99).await;
    assert!(!always.passed && !always.flaky, "{always:?}");
    let never = run_with(0).await;
    assert!(never.passed && !never.flaky);
}
