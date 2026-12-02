//! Hidden tests with a real container runtime.
//! - The coder sandbox cannot see the data directory (needs docker/podman).
//! - Real pytest validation against stubs (also needs network to build the
//!   pytest image: ATTESTMR_TEST_NETWORK=1).
#![allow(clippy::unwrap_used, clippy::expect_used)] // Panicking is how a test fails.

mod common;

use std::collections::BTreeMap;
use std::process::Command;
use std::time::Duration;

use attestmr_core::config::{ContainerRuntime, SandboxConfig};
use attestmr_core::Role;
use attestmr_sandbox::runtime::detect;
use attestmr_sandbox::{ContainerSandbox, Limits, Network, Sandbox, SandboxSpec};
use attestmr_spec::hidden::conventions::TestConventions;
use attestmr_spec::hidden::{author_suite, keygen, seal, AuthorContext, HiddenSuite, TestLanguage};
use attestmr_testkit::FakeLlm;
use serde_json::json;

async fn sandbox() -> Option<ContainerSandbox> {
    match detect(ContainerRuntime::Auto).await {
        Ok(rt) => Some(ContainerSandbox::new(rt)),
        Err(e) => {
            eprintln!("skipping: {e}");
            None
        }
    }
}

fn network_enabled() -> bool {
    let on = std::env::var("ATTESTMR_TEST_NETWORK").ok().as_deref() == Some("1");
    if !on {
        eprintln!("skipping: set ATTESTMR_TEST_NETWORK=1 to run");
    }
    on
}

#[tokio::test]
async fn coder_sandbox_cannot_see_the_data_directory() {
    let Some(sb) = sandbox().await else { return };
    let rt = sb.runtime().clone();
    if !Command::new(&rt.binary)
        .args(["image", "inspect", "alpine:3.21"])
        .output()
        .unwrap()
        .status
        .success()
        && !Command::new(&rt.binary)
            .args(["pull", "-q", "alpine:3.21"])
            .status()
            .unwrap()
            .success()
    {
        eprintln!("skipping: alpine image unavailable");
        return;
    }
    let data = tempfile::tempdir().unwrap();
    let worktree = tempfile::tempdir().unwrap();
    let (secret, _) = keygen();
    let suite = HiddenSuite {
        run_id: "r".into(),
        spec_hash: "h".into(),
        language: TestLanguage::Python,
        author_model: "m".into(),
        tests: vec![],
        unverified: vec![],
        dropped: vec![],
        native_language: None,
    };
    seal(data.path(), &suite, &secret).unwrap();
    let sealed = data.path().join("hidden/r/suite.age");
    assert!(sealed.exists());
    let script = format!(
        "find / -xdev \\( -name suite.age -o -name manifest.json \\) 2>/dev/null; ls {} 2>&1 || echo NO_DATA_DIR",
        data.path().display()
    );
    let out = sb
        .run(&SandboxSpec {
            image: "alpine:3.21".into(),
            command: vec!["sh".into(), "-c".into(), script],
            workdir: worktree.path().to_path_buf(),
            env: BTreeMap::new(),
            network: Network::Off,
            limits: Limits {
                cpus: 1.0,
                memory_mb: 128,
                pids: 64,
                timeout: Duration::from_secs(60),
                tmpfs_mb: 16,
            },
            output_limit: 64 * 1024,
            mounts: vec![],
            docker: None,
        })
        .await
        .unwrap();
    assert!(
        !out.stdout.contains("suite.age") && !out.stdout.contains("manifest.json"),
        "{out:?}"
    );
    assert!(out.stdout.contains("NO_DATA_DIR"), "{out:?}");
}

#[tokio::test]
async fn real_pytest_drops_a_tautological_test() {
    if !network_enabled() {
        return;
    }
    let Some(sb) = sandbox().await else { return };
    // An image with pytest preinstalled, so the run needs no egress proxy.
    let image = "attestmr-test-pytest:latest";
    let mut build = Command::new(&sb.runtime().binary)
        .args(["build", "-q", "-t", image, "-"])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::null())
        .spawn()
        .unwrap();
    std::io::Write::write_all(
        &mut build.stdin.take().unwrap(),
        b"FROM python:3.13-slim\nRUN pip install --no-cache-dir 'pytest>=8,<9'\n",
    )
    .unwrap();
    assert!(build.wait().unwrap().success());
    let spec = common::spec();
    let mut config = SandboxConfig::default();
    config
        .images
        .insert(attestmr_core::config::Language::Python, image.into());
    let llm = FakeLlm::new("author-model");
    llm.on_role(
        Role::TestAuthor,
        &json!({"tests": [
            common::draft(1, "starts_pending", &common::good_test()),
            common::draft(2, "rejects_zero_days", "import pytest\nfrom leave.service import submit_request\n\ndef test_req001_c2_rejects_zero_days():\n    with pytest.raises(ValueError):\n        submit_request(7, 0)\n"),
            common::draft(2, "tautology", "def test_req001_c2_tautology():\n    assert 1 + 1 == 2\n"),
        ]})
        .to_string(),
    );
    llm.on_role(Role::TestAuthor, &json!({"tests": [common::draft(2, "tautology", "def test_req001_c2_tautology():\n    assert True\n")]}).to_string());
    let conv = TestConventions {
        language: TestLanguage::Python,
        repo_framework: None,
        fixture_names: vec![],
    };
    let authored = author_suite(
        &spec,
        &AuthorContext {
            provider: &llm,
            judge: None,
            sandbox: &sb,
            sandbox_config: &config,
            conventions: &conv,
            native: None,
        },
    )
    .await
    .unwrap();
    let kept: Vec<&str> = authored.tests.iter().map(|t| t.key.as_str()).collect();
    assert_eq!(
        kept,
        vec![
            "test_req001_c1_starts_pending",
            "test_req001_c2_rejects_zero_days"
        ],
        "{:?}",
        authored.dropped
    );
    assert_eq!(authored.dropped[0].key, "test_req001_c2_tautology");

    let unverified: Vec<_> = authored
        .unverified
        .iter()
        .map(|u| (u.requirement.as_str(), u.criterion))
        .collect();
    assert!(unverified.is_empty(), "{unverified:?}");
}
