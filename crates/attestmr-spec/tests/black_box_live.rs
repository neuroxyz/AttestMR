//! A Go HTTP service checked by a hidden Python test, with the service in its
//! own container: the correct branch passes, a buggy one fails. Uses real
//! images and the egress proxy (attestmr:dev by default), so it only runs with
//! ATTESTMR_LANG_E2E=1.
#![allow(clippy::unwrap_used, clippy::expect_used)] // Panicking is how a test fails.

mod common;

use std::path::Path;

use attestmr_core::config::{ContainerRuntime, Language, ProjectConfig, SandboxConfig};
use attestmr_core::Redactor;
use attestmr_sandbox::{ContainerSandbox, ProxySetup};
use attestmr_spec::hidden::{run_against_branch, HiddenSuite, HiddenTest, TestLanguage};

const MAIN: &str = r#"package main

import (
	"encoding/json"
	"net/http"
	"strconv"
	"strings"
)

func total(xs []int) int {
	t := 0
	for _, x := range xs {
		t += x
	}
	return t BUG
}

func main() {
	http.HandleFunc("/total", func(w http.ResponseWriter, r *http.Request) {
		var xs []int
		for _, p := range strings.Split(r.URL.Query().Get("xs"), ",") {
			n, _ := strconv.Atoi(p)
			xs = append(xs, n)
		}
		json.NewEncoder(w).Encode(map[string]int{"total": total(xs)})
	})
	http.ListenAndServe(":8080", nil)
}
"#;

const TEST: &str = r#"import json, os, urllib.request

def test_req_001_c1_sums():
    with urllib.request.urlopen(os.environ["ATTESTMR_BASE_URL"] + "/total?xs=1,2,3") as r:
        assert json.load(r)["total"] == 6
"#;

fn git(dir: &Path, args: &[&str]) {
    assert!(std::process::Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .status()
        .unwrap()
        .success());
}

#[tokio::test]
async fn hidden_tests_reach_a_go_service_in_its_own_container() {
    if std::env::var("ATTESTMR_LANG_E2E").as_deref() != Ok("1") {
        eprintln!("skipping: set ATTESTMR_LANG_E2E=1");
        return;
    }
    let repo = tempfile::tempdir().unwrap();
    std::fs::write(
        repo.path().join("go.mod"),
        "module example.com/cart\n\ngo 1.22\n",
    )
    .unwrap();
    std::fs::write(repo.path().join("main.go"), MAIN.replace(" BUG", "")).unwrap();
    git(repo.path(), &["init", "-q", "-b", "main"]);
    git(repo.path(), &["add", "-A"]);
    git(
        repo.path(),
        &[
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@example.com",
            "commit",
            "-qm",
            "good",
        ],
    );
    git(repo.path(), &["checkout", "-qb", "buggy"]);
    std::fs::write(repo.path().join("main.go"), MAIN.replace(" BUG", " + 1")).unwrap();
    git(
        repo.path(),
        &[
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@example.com",
            "commit",
            "-qam",
            "bug",
        ],
    );

    let mut spec = common::spec();
    spec.contract = serde_json::from_value(serde_json::json!({"items": [
        {"kind": "http_endpoint", "method": "GET", "path": "/total", "responses": [{"status": 200, "description": "the sum"}],
         "description": "Sum of xs", "requirements": ["REQ-001"]}
    ]}))
    .unwrap();
    spec.requirements[0].acceptance_criteria.truncate(1);
    let suite = HiddenSuite {
        run_id: "r".into(),
        spec_hash: spec.hash(),
        language: TestLanguage::Python,
        author_model: "m".into(),
        tests: vec![HiddenTest {
            key: "test_req_001_c1_sums".into(),
            requirement: "REQ-001".into(),
            criterion: 1,
            code: TEST.into(),
        }],
        unverified: vec![],
        dropped: vec![],
    };
    let project = ProjectConfig {
        languages: vec![Language::Go],
        install_commands: vec!["go mod download".into()],
        build_commands: vec!["go build -o /work/.pg-cache/app .".into()],
        serve_command: Some("/work/.pg-cache/app".into()),
        serve_port: 8080,
        ..ProjectConfig::default()
    };
    let config = SandboxConfig {
        runtime: ContainerRuntime::Auto,
        timeout_secs: 600,
        ..SandboxConfig::default()
    };
    let proxy = std::env::var("ATTESTMR_PROXY_IMAGE").unwrap_or_else(|_| "attestmr:dev".into());
    let sandbox = ContainerSandbox::from_config(&config, Redactor::new())
        .await
        .unwrap()
        .with_proxy(ProxySetup::from_image(proxy));

    let good = run_against_branch(
        &suite,
        &spec,
        repo.path(),
        "main",
        &project,
        &sandbox,
        &config,
    )
    .await
    .unwrap();
    assert!(
        good.infrastructure_error.is_none(),
        "{:?}",
        good.infrastructure_error
    );
    assert!(good.all_passed(), "{:?}", good.results);
    let bad = run_against_branch(
        &suite,
        &spec,
        repo.path(),
        "buggy",
        &project,
        &sandbox,
        &config,
    )
    .await
    .unwrap();
    assert!(
        bad.infrastructure_error.is_none(),
        "{:?}",
        bad.infrastructure_error
    );
    assert!(
        !bad.all_passed(),
        "the off-by-one must fail: {:?}",
        bad.results
    );
}

const CLI_MAIN: &str = r#"package main

import (
	"fmt"
	"os"
	"strconv"
)

func main() {
	if len(os.Args) < 2 || os.Args[1] != "total" {
		fmt.Fprintln(os.Stderr, "usage: cart total N...")
		os.Exit(2)
	}
	t := 0
	for _, a := range os.Args[2:] {
		n, err := strconv.Atoi(a)
		if err != nil {
			fmt.Fprintln(os.Stderr, "not a number:", a)
			os.Exit(1)
		}
		t += n
	}
	fmt.Println(t BUG)
}
"#;

const CLI_TEST: &str = r#"def test_req_001_c1_sums(run_cli):
    code, out, err = run_cli("total", "1", "2", "3")
    assert code == 0, err
    assert out.strip() == "6"
    code, out, err = run_cli("total", "x")
    assert code == 1 and "not a number" in err
"#;

#[tokio::test]
async fn hidden_tests_run_a_go_cli_in_its_own_container() {
    if std::env::var("ATTESTMR_LANG_E2E").as_deref() != Ok("1") {
        eprintln!("skipping: set ATTESTMR_LANG_E2E=1");
        return;
    }
    let repo = tempfile::tempdir().unwrap();
    std::fs::write(
        repo.path().join("go.mod"),
        "module example.com/cart\n\ngo 1.22\n",
    )
    .unwrap();
    std::fs::write(repo.path().join("main.go"), CLI_MAIN.replace(" BUG", "")).unwrap();
    git(repo.path(), &["init", "-q", "-b", "main"]);
    git(repo.path(), &["add", "-A"]);
    git(
        repo.path(),
        &[
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@example.com",
            "commit",
            "-qm",
            "good",
        ],
    );
    git(repo.path(), &["checkout", "-qb", "buggy"]);
    std::fs::write(repo.path().join("main.go"), CLI_MAIN.replace(" BUG", "+1")).unwrap();
    git(
        repo.path(),
        &[
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@example.com",
            "commit",
            "-qam",
            "bug",
        ],
    );

    let mut spec = common::spec();
    spec.contract = serde_json::from_value(serde_json::json!({"items": [
        {"kind": "cli_command", "command": "cart total 1 2 3", "exit_codes": [{"code": 0, "meaning": "ok"}], "description": "Sum", "requirements": ["REQ-001"]}
    ]}))
    .unwrap();
    spec.requirements[0].acceptance_criteria.truncate(1);
    let suite = HiddenSuite {
        run_id: "r".into(),
        spec_hash: spec.hash(),
        language: TestLanguage::Python,
        author_model: "m".into(),
        tests: vec![HiddenTest {
            key: "test_req_001_c1_sums".into(),
            requirement: "REQ-001".into(),
            criterion: 1,
            code: CLI_TEST.into(),
        }],
        unverified: vec![],
        dropped: vec![],
    };
    let project = ProjectConfig {
        languages: vec![Language::Go],
        build_commands: vec!["go build -o /work/.pg-cache/cart .".into()],
        cli_command: Some("/work/.pg-cache/cart".into()),
        ..ProjectConfig::default()
    };
    let config = SandboxConfig {
        runtime: ContainerRuntime::Auto,
        timeout_secs: 600,
        ..SandboxConfig::default()
    };
    let proxy = std::env::var("ATTESTMR_PROXY_IMAGE").unwrap_or_else(|_| "attestmr:dev".into());
    let sandbox = ContainerSandbox::from_config(&config, Redactor::new())
        .await
        .unwrap()
        .with_proxy(ProxySetup::from_image(proxy));
    let good = run_against_branch(
        &suite,
        &spec,
        repo.path(),
        "main",
        &project,
        &sandbox,
        &config,
    )
    .await
    .unwrap();
    assert!(
        good.infrastructure_error.is_none(),
        "{:?}",
        good.infrastructure_error
    );
    assert!(good.all_passed(), "{:?}", good.results);
    let bad = run_against_branch(
        &suite,
        &spec,
        repo.path(),
        "buggy",
        &project,
        &sandbox,
        &config,
    )
    .await
    .unwrap();
    assert!(!bad.all_passed(), "{:?}", bad.results);
}
