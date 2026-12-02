//! Real pytest + coverage.py in the sandbox. Needs a container runtime and
//! network to build the image: ATTESTMR_TEST_NETWORK=1.
#![allow(clippy::unwrap_used, clippy::expect_used)] // Panicking is how a test fails.

use std::process::{Command, Stdio};

use attestmr_core::config::{ContainerRuntime, Language, ProjectConfig, SandboxConfig};
use attestmr_core::Redactor;
use attestmr_quality::coverage::changed_coverage;
use attestmr_quality::step::is_test_path;
use attestmr_quality::visible::run_visible;
use attestmr_sandbox::runtime::detect;
use attestmr_sandbox::ContainerSandbox;

fn git(dir: &std::path::Path, args: &[&str]) {
    assert!(Command::new("git")
        .current_dir(dir)
        .args([
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@e",
            "-c",
            "core.hooksPath=/dev/null"
        ])
        .args(args)
        .status()
        .unwrap()
        .success());
}

#[tokio::test]
async fn coverage_py_measures_changed_lines() {
    if std::env::var("ATTESTMR_TEST_NETWORK").ok().as_deref() != Some("1") {
        return eprintln!("skipping: set ATTESTMR_TEST_NETWORK=1 to run");
    }
    let rt = detect(ContainerRuntime::Auto).await.unwrap();
    let image = "attestmr-test-pycov:latest";
    let mut build = Command::new(&rt.binary)
        .args(["build", "-q", "-t", image, "-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    std::io::Write::write_all(
        &mut build.stdin.take().unwrap(),
        b"FROM python:3.13-slim\nRUN pip install --no-cache-dir 'pytest>=8,<9' 'coverage>=7,<8'\n",
    )
    .unwrap();
    assert!(build.wait().unwrap().success());

    let repo = tempfile::tempdir().unwrap();
    git(repo.path(), &["init", "-q", "-b", "main"]);
    std::fs::create_dir_all(repo.path().join("tests")).unwrap();
    std::fs::write(
        repo.path().join("calc.py"),
        "def add(a, b):\n    return a + b\n",
    )
    .unwrap();
    std::fs::write(
        repo.path().join("tests/test_calc.py"),
        "from calc import add\n\ndef test_add():\n    assert add(1, 2) == 3\n",
    )
    .unwrap();
    git(repo.path(), &["add", "-A"]);
    git(repo.path(), &["commit", "-qm", "init"]);
    git(repo.path(), &["checkout", "-qb", "work"]);
    std::fs::write(
        repo.path().join("calc.py"),
        "def add(a, b):\n    return a + b\n\n\ndef sub(a, b):\n    return a - b\n",
    )
    .unwrap();
    git(repo.path(), &["commit", "-qam", "sub"]);

    let mut config = SandboxConfig::default();
    config.images.insert(Language::Python, image.into());
    let project = ProjectConfig {
        languages: vec![Language::Python],
        test_commands: vec!["python -m pytest -q -p no:cacheprovider".into()],
        ..ProjectConfig::default()
    };
    let sb = ContainerSandbox::new(rt);
    let run = run_visible(
        repo.path(),
        "work",
        &project,
        &sb,
        &config,
        &Redactor::new(),
        &[],
    )
    .await
    .unwrap();
    assert!(run.tests_passed(), "{:?}", run.commands);
    let map = run
        .coverage
        .unwrap_or_else(|| panic!("{:?}", run.coverage_error));
    let changed = attestmr_analysis::diff::changed_lines(repo.path(), "main", "work").unwrap();
    let cov = changed_coverage(&map, &changed, is_test_path);
    // `def sub` runs at import; its body never runs.
    assert_eq!((cov.covered, cov.total), (1, 2), "{cov:?}");
    assert_eq!(cov.uncovered["calc.py"], vec![6]);
}
