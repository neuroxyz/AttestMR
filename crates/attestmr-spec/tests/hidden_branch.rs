//! Sealed tests against a real branch: a correct implementation passes, a
//! buggy one fails, and the coder hears only which criterion fails.
//! Needs a container runtime and network to build the pytest image:
//! ATTESTMR_TEST_NETWORK=1.
#![allow(clippy::unwrap_used, clippy::expect_used)] // Panicking is how a test fails.

mod common;

use std::process::{Command, Stdio};

use attestmr_core::config::{ContainerRuntime, Language, ProjectConfig, SandboxConfig};
use attestmr_sandbox::runtime::detect;
use attestmr_sandbox::ContainerSandbox;
use attestmr_spec::hidden::{
    coder_feedback, render_feedback, run_against_branch, HiddenSuite, HiddenTest, TestLanguage,
};

fn git(dir: &std::path::Path, args: &[&str]) {
    let ok = Command::new("git")
        .current_dir(dir)
        .args([
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@example.com",
            "-c",
            "core.hooksPath=/dev/null",
        ])
        .args(args)
        .status()
        .unwrap();
    assert!(ok.success(), "git {args:?}");
}

#[tokio::test]
async fn correct_branch_passes_buggy_branch_gets_limited_feedback() {
    if std::env::var("ATTESTMR_TEST_NETWORK").ok().as_deref() != Some("1") {
        eprintln!("skipping: set ATTESTMR_TEST_NETWORK=1 to run");
        return;
    }
    let rt = detect(ContainerRuntime::Auto).await.unwrap();
    let image = "attestmr-test-pytest:latest";
    let mut build = Command::new(&rt.binary)
        .args(["build", "-q", "-t", image, "-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    std::io::Write::write_all(
        &mut build.stdin.take().unwrap(),
        b"FROM python:3.13-slim\nRUN pip install --no-cache-dir 'pytest>=8,<9'\n",
    )
    .unwrap();
    assert!(build.wait().unwrap().success());
    let sb = ContainerSandbox::new(rt);
    let mut config = SandboxConfig::default();
    config.images.insert(Language::Python, image.into());

    let spec = common::spec();
    let suite = HiddenSuite {
        run_id: "r".into(),
        spec_hash: spec.hash(),
        language: TestLanguage::Python,
        author_model: "m".into(),
        tests: vec![
            HiddenTest { key: "test_req001_c1_starts_pending".into(), requirement: "REQ-001".into(), criterion: 1, code: common::good_test(), path: None },
            HiddenTest {
                key: "test_req001_c2_rejects_zero_days".into(),
                requirement: "REQ-001".into(),
                criterion: 2,
                code: "import pytest\nfrom leave.service import submit_request\n\ndef test_req001_c2_rejects_zero_days():\n    with pytest.raises(ValueError):\n        submit_request(7, 0)\n".into(),
                path: None,
            },
        ],
        unverified: vec![],
        dropped: vec![],
        native_language: None,
    };

    let repo = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(repo.path().join("leave")).unwrap();
    std::fs::write(repo.path().join("leave/__init__.py"), "").unwrap();
    git(repo.path(), &["init", "-q", "-b", "main"]);
    std::fs::write(repo.path().join("leave/service.py"), "def submit_request(employee_id, days):\n    if days <= 0:\n        raise ValueError('days')\n    return 'pending'\n").unwrap();
    git(repo.path(), &["add", "-A"]);
    git(repo.path(), &["commit", "-qm", "good"]);
    git(repo.path(), &["checkout", "-qb", "buggy"]);
    std::fs::write(
        repo.path().join("leave/service.py"),
        "def submit_request(employee_id, days):\n    return 'pending'\n",
    )
    .unwrap();
    git(repo.path(), &["commit", "-qam", "bug"]);

    let project = ProjectConfig::default();
    let good = run_against_branch(&suite, &spec, repo.path(), "main", &project, &sb, &config)
        .await
        .unwrap();
    assert!(good.all_passed(), "{good:?}");
    let bad = run_against_branch(&suite, &spec, repo.path(), "buggy", &project, &sb, &config)
        .await
        .unwrap();
    assert!(!bad.all_passed());
    let feedback = render_feedback(&coder_feedback(&bad));
    assert!(feedback.contains("REQ-001: Given an employee, when they submit 0 days, then a ValueError is raised — failing"), "{feedback}");
    for leak in ["pytest", "submit_request(7", "raises", "test_req001"] {
        assert!(
            !feedback.contains(leak),
            "feedback leaks {leak:?}: {feedback}"
        );
    }
    // The hidden tests never touched the repository.
    assert!(!repo.path().join(".attestmr_hidden").exists());
}
