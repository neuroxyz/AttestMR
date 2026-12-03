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
            path: None,
        }],
        unverified: vec![],
        dropped: vec![],
        native_language: None,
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
            path: None,
        }],
        unverified: vec![],
        dropped: vec![],
        native_language: None,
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

const DB_MAIN: &str = r#"package main

import (
	"database/sql"
	"fmt"
	"net/http"
	"os"
	"strconv"

	_ "github.com/lib/pq"
)

func main() {
	db, err := sql.Open("postgres", os.Getenv("DATABASE_URL"))
	if err != nil {
		panic(err)
	}
	if err := db.Ping(); err != nil {
		fmt.Fprintln(os.Stderr, "no database:", err)
		os.Exit(1)
	}
	if _, err := db.Exec("CREATE TABLE IF NOT EXISTS orders (id serial PRIMARY KEY, total int NOT NULL)"); err != nil {
		panic(err)
	}
	http.HandleFunc("/orders", func(w http.ResponseWriter, r *http.Request) {
		t, _ := strconv.Atoi(r.URL.Query().Get("total"))
		db.Exec("INSERT INTO orders (total) VALUES ($1)", t BUG)
		w.WriteHeader(201)
		fmt.Fprint(w, "{}")
	})
	http.HandleFunc("/orders/sum", func(w http.ResponseWriter, r *http.Request) {
		var s int
		db.QueryRow("SELECT coalesce(sum(total), 0) FROM orders").Scan(&s)
		fmt.Fprintf(w, `{"sum": %d}`, s)
	})
	http.ListenAndServe(":8080", nil)
}
"#;

const DB_TEST: &str = r#"def test_req_001_c1_orders_add_up(api):
    for t in (5, 7):
        status, _ = api.post(f"/orders?total={t}")
        assert status == 201
    status, body = api.get("/orders/sum")
    assert status == 200 and body["sum"] == 12, body
"#;

#[tokio::test]
async fn hidden_tests_reach_a_service_that_needs_its_database() {
    use attestmr_core::config::ServiceConfig;
    if std::env::var("ATTESTMR_LANG_E2E").as_deref() != Ok("1") {
        eprintln!("skipping: set ATTESTMR_LANG_E2E=1");
        return;
    }
    let repo = tempfile::tempdir().unwrap();
    let r = repo.path();
    std::fs::write(
        r.join("go.mod"),
        "module example.com/shop\n\ngo 1.22\n\nrequire github.com/lib/pq v1.10.9\n",
    )
    .unwrap();
    std::fs::write(r.join("main.go"), DB_MAIN.replace(" BUG", "")).unwrap();
    git(r, &["init", "-q", "-b", "main"]);
    git(r, &["add", "-A"]);
    git(
        r,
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
    git(r, &["checkout", "-qb", "buggy"]);
    std::fs::write(r.join("main.go"), DB_MAIN.replace(" BUG", "+1")).unwrap();
    git(
        r,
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
        {"kind": "http_endpoint", "method": "POST", "path": "/orders", "responses": [{"status": 201, "description": "stored"}],
         "description": "Store an order", "requirements": ["REQ-001"]}
    ]}))
    .unwrap();
    spec.requirements[0].acceptance_criteria.truncate(1);
    let suite = HiddenSuite {
        run_id: "r".into(),
        spec_hash: spec.hash(),
        language: TestLanguage::Python,
        author_model: "m".into(),
        tests: vec![HiddenTest {
            key: "test_req_001_c1_orders_add_up".into(),
            requirement: "REQ-001".into(),
            criterion: 1,
            code: DB_TEST.into(),
            path: None,
        }],
        unverified: vec![],
        dropped: vec![],
        native_language: None,
    };
    let project = ProjectConfig {
        languages: vec![Language::Go],
        install_commands: vec!["go mod download".into()],
        build_commands: vec!["go build -o /work/.pg-cache/app .".into()],
        serve_command: Some("/work/.pg-cache/app".into()),
        serve_port: 8080,
        services: vec![ServiceConfig {
            name: "db".into(),
            image: "postgres:16-alpine".into(),
            env: [("POSTGRES_PASSWORD".to_owned(), "test".to_owned())].into(),
            command: vec![],
            ready: None,
        }],
        env: [(
            "DATABASE_URL".to_owned(),
            "postgres://postgres:test@db:5432/postgres?sslmode=disable".to_owned(),
        )]
        .into(),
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
    let good = run_against_branch(&suite, &spec, r, "main", &project, &sandbox, &config)
        .await
        .unwrap();
    assert!(
        good.infrastructure_error.is_none(),
        "{:?}",
        good.infrastructure_error
    );
    assert!(good.all_passed(), "{:?}", good.results);
    let bad = run_against_branch(&suite, &spec, r, "buggy", &project, &sandbox, &config)
        .await
        .unwrap();
    assert!(!bad.all_passed(), "{:?}", bad.results);
    // Without the database the service cannot start at all.
    let alone = ProjectConfig {
        services: vec![],
        ..project.clone()
    };
    let without = run_against_branch(&suite, &spec, r, "main", &alone, &sandbox, &config)
        .await
        .unwrap();
    assert!(!without.all_passed(), "{:?}", without.results);
}

const GATEWAY: &str = r#"package main

import (
	"io"
	"net/http"
)

func main() {
	http.HandleFunc("/quote", func(w http.ResponseWriter, r *http.Request) {
		resp, err := http.Get("http://pricing:8081/price")
		if err != nil {
			http.Error(w, err.Error(), 502)
			return
		}
		defer resp.Body.Close()
		io.Copy(w, resp.Body)
	})
	http.ListenAndServe(":8080", nil)
}
"#;

const PRICING: &str = r#"package main

import "net/http"

func main() {
	http.HandleFunc("/price", func(w http.ResponseWriter, r *http.Request) {
		w.Write([]byte(`{"price": PRICE}`))
	})
	http.ListenAndServe(":8081", nil)
}
"#;

/// A gateway that calls a second service: the hidden test reaches only the
/// gateway, and the pricing service runs next to it under its component
/// name. A bug in the second service fails the test.
#[tokio::test]
async fn hidden_tests_reach_a_gateway_with_the_services_behind_it() {
    if std::env::var("ATTESTMR_LANG_E2E").as_deref() != Ok("1") {
        eprintln!("skipping: set ATTESTMR_LANG_E2E=1");
        return;
    }
    let repo = tempfile::tempdir().unwrap();
    let r = repo.path();
    for (dir, module, code) in [
        ("gateway", "gw", GATEWAY.to_owned()),
        ("pricing", "pricing", PRICING.replace("PRICE", "42")),
    ] {
        std::fs::create_dir_all(r.join(dir)).unwrap();
        std::fs::write(
            r.join(dir).join("go.mod"),
            format!("module example.com/{module}\n\ngo 1.22\n"),
        )
        .unwrap();
        std::fs::write(r.join(dir).join("main.go"), code).unwrap();
    }
    let commit = |msg: &str| {
        git(r, &["add", "-A"]);
        git(
            r,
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
    };
    git(r, &["init", "-q", "-b", "main"]);
    commit("good");
    git(r, &["checkout", "-qb", "buggy"]);
    std::fs::write(r.join("pricing/main.go"), PRICING.replace("PRICE", "99")).unwrap();
    commit("bug");

    let mut spec = common::spec();
    spec.contract = serde_json::from_value(serde_json::json!({"items": [
        {"kind": "http_endpoint", "method": "GET", "path": "/quote", "responses": [{"status": 200, "description": "the price"}],
         "description": "Current price", "requirements": ["REQ-001"]}
    ]}))
    .unwrap();
    spec.requirements[0].acceptance_criteria.truncate(1);
    let suite = HiddenSuite {
        run_id: "r".into(),
        spec_hash: spec.hash(),
        language: TestLanguage::Python,
        native_language: None,
        author_model: "m".into(),
        tests: vec![HiddenTest {
            key: "test_req_001_c1_quote".into(),
            requirement: "REQ-001".into(),
            criterion: 1,
            code: "import json, os, urllib.request\n\ndef test_req_001_c1_quote():\n    with urllib.request.urlopen(os.environ[\"ATTESTMR_BASE_URL\"] + \"/quote\") as r:\n        assert json.load(r)[\"price\"] == 42\n".into(),
            path: None,
        }],
        unverified: vec![],
        dropped: vec![],
    };
    let config = attestmr_core::config::Config::from_toml(
        r#"
        [project]
        entry_component = "gateway"
        [[project.components]]
        name = "pricing"
        path = "pricing"
        languages = ["go"]
        build_commands = ["go build -o /work/.pg-cache/pricing ."]
        serve_command = "/work/.pg-cache/pricing"
        serve_port = 8081
        [[project.components]]
        name = "gateway"
        path = "gateway"
        languages = ["go"]
        build_commands = ["go build -o /work/.pg-cache/gateway ."]
        serve_command = "/work/.pg-cache/gateway"
        serve_port = 8080
        "#,
    )
    .unwrap();
    let project = config.project.service_view();
    assert_eq!(
        project.companions.len(),
        1,
        "pricing runs next to the gateway"
    );
    let sandbox_config = SandboxConfig {
        runtime: ContainerRuntime::Auto,
        timeout_secs: 600,
        ..SandboxConfig::default()
    };
    let proxy = std::env::var("ATTESTMR_PROXY_IMAGE").unwrap_or_else(|_| "attestmr:dev".into());
    let sandbox = ContainerSandbox::from_config(&sandbox_config, Redactor::new())
        .await
        .unwrap()
        .with_proxy(ProxySetup::from_image(proxy));
    let good = run_against_branch(
        &suite,
        &spec,
        r,
        "main",
        &project,
        &sandbox,
        &sandbox_config,
    )
    .await
    .unwrap();
    assert!(
        good.all_passed(),
        "{:?} {:?}",
        good.infrastructure_error,
        good.results
    );
    let bad = run_against_branch(
        &suite,
        &spec,
        r,
        "buggy",
        &project,
        &sandbox,
        &sandbox_config,
    )
    .await
    .unwrap();
    assert!(
        bad.infrastructure_error.is_none() && !bad.all_passed(),
        "{:?} {:?}",
        bad.infrastructure_error,
        bad.results
    );
}

/// A real Spring Cloud system started whole: the hidden test calls the API
/// gateway, which finds the customers and vets services through the Eureka
/// discovery server, all on shared localhost as `attestmr init` configures
/// them. Needs ATTESTMR_SPRING_CLOUD_REPO (a git checkout of
/// spring-petclinic-microservices) and ATTESTMR_SPRING_CLOUD_CONFIG (the
/// attestmr.toml init wrote for it).
#[tokio::test]
async fn a_whole_spring_cloud_system_serves_through_its_gateway() {
    let (Ok(repo), Ok(config_path)) = (
        std::env::var("ATTESTMR_SPRING_CLOUD_REPO"),
        std::env::var("ATTESTMR_SPRING_CLOUD_CONFIG"),
    ) else {
        eprintln!("skipping: set ATTESTMR_SPRING_CLOUD_REPO and ATTESTMR_SPRING_CLOUD_CONFIG");
        return;
    };
    let config =
        attestmr_core::config::Config::from_toml(&std::fs::read_to_string(&config_path).unwrap())
            .unwrap();
    let project = config.project.service_view();
    assert!(project.shared_localhost);
    assert!(
        project.companions.len() >= 5,
        "{:?}",
        project.companions.len()
    );
    let mut spec = common::spec();
    spec.contract = serde_json::from_value(serde_json::json!({"items": [
        {"kind": "http_endpoint", "method": "GET", "path": "/api/customer/owners", "responses": [{"status": 200, "description": "owners"}],
         "description": "Owners, through the gateway", "requirements": ["REQ-001"]}
    ]}))
    .unwrap();
    spec.requirements[0].acceptance_criteria.truncate(1);
    // Services register with Eureka after they start listening, so the
    // first calls through the gateway can find no instance yet.
    let code = r#"import json, os, time, urllib.request

def get(path):
    deadline = time.time() + 240
    while True:
        try:
            with urllib.request.urlopen(os.environ["ATTESTMR_BASE_URL"] + path, timeout=10) as r:
                return json.load(r)
        except Exception:
            if time.time() > deadline:
                raise
            time.sleep(3)

def test_req_001_c1_owners_and_vets():
    owners = get("/api/customer/owners")
    vets = get("/api/vet/vets")
    print("owners", owners, "vets", vets)
    assert isinstance(owners, list) and isinstance(vets, list)
"#;
    let suite = HiddenSuite {
        run_id: "r".into(),
        spec_hash: spec.hash(),
        language: TestLanguage::Python,
        native_language: None,
        author_model: "m".into(),
        tests: vec![HiddenTest {
            key: "test_req_001_c1_owners_and_vets".into(),
            requirement: "REQ-001".into(),
            criterion: 1,
            code: code.into(),
            path: None,
        }],
        unverified: vec![],
        dropped: vec![],
    };
    let sandbox_config = SandboxConfig {
        timeout_secs: 1800,
        ..config.sandbox.clone()
    };
    let proxy = std::env::var("ATTESTMR_PROXY_IMAGE").unwrap_or_else(|_| "attestmr:dev".into());
    let sandbox = ContainerSandbox::from_config(&sandbox_config, Redactor::new())
        .await
        .unwrap()
        .with_proxy(ProxySetup::from_image(proxy));
    let branch = std::env::var("ATTESTMR_SPRING_CLOUD_BRANCH").unwrap_or_else(|_| "main".into());
    let run = run_against_branch(
        &suite,
        &spec,
        Path::new(&repo),
        &branch,
        &project,
        &sandbox,
        &sandbox_config,
    )
    .await
    .unwrap();
    assert!(
        run.all_passed(),
        "{:?} {:?}",
        run.infrastructure_error,
        run.results
    );
}
