//! Hidden tests in the project's own language (Go here), against a real
//! container runtime: authored tests must fail on the base branch, then
//! decide a correct branch from a buggy one. Needs ATTESTMR_LANG_E2E=1.
#![allow(clippy::unwrap_used, clippy::expect_used)] // Panicking is how a test fails.

use std::path::Path;
use std::process::Command;

use attestmr_core::config::{ContainerRuntime, Language, ProjectConfig, SandboxConfig};
use attestmr_core::Role;
use attestmr_sandbox::runtime::detect;
use attestmr_sandbox::ContainerSandbox;
use attestmr_spec::hidden::author::NativeAuthoring;
use attestmr_spec::hidden::conventions::TestConventions;
use attestmr_spec::hidden::{
    author_suite, run_against_branch, AuthorContext, HiddenSuite, TestLanguage,
};
use attestmr_spec::native::NativeProofs;
use attestmr_spec::spec::SCHEMA_VERSION;
use attestmr_spec::*;
use attestmr_testkit::FakeLlm;
use serde_json::json;

fn git(dir: &Path, args: &[&str]) {
    let out = Command::new("git")
        .current_dir(dir)
        .args([
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@example.com",
            "-c",
            "commit.gpgsign=false",
        ])
        .args(args)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

fn write(dir: &Path, path: &str, text: &str) {
    std::fs::write(dir.join(path), text).unwrap();
}

/// `main` has Add only; `good` adds a correct Discount, `buggy` a wrong one.
fn repo() -> tempfile::TempDir {
    let d = tempfile::tempdir().unwrap();
    let r = d.path();
    git(r, &["init", "-q", "-b", "main"]);
    write(r, "go.mod", "module calc\n\ngo 1.21\n");
    write(
        r,
        "calc.go",
        "package calc\n\nfunc Add(a, b int) int { return a + b }\n",
    );
    git(r, &["add", "."]);
    git(r, &["commit", "-q", "-m", "add"]);
    for (branch, body) in [("good", "total - total*pct/100"), ("buggy", "total - pct")] {
        git(r, &["checkout", "-q", "-b", branch, "main"]);
        write(
            r,
            "discount.go",
            &format!("package calc\n\nfunc Discount(total, pct int) int {{ return {body} }}\n"),
        );
        git(r, &["add", "."]);
        git(r, &["commit", "-q", "-m", "discount"]);
    }
    git(r, &["checkout", "-q", "main"]);
    d
}

fn spec() -> Spec {
    let contract: InterfaceContract = serde_json::from_value(json!({"items": [
        {"kind": "function", "module": "calc", "name": "Discount",
         "signature": "func Discount(total, pct int) int", "params": [], "returns": "int",
         "description": "Total after a percentage discount", "requirements": ["REQ-001"]}
    ]}))
    .unwrap();
    Spec {
        schema_version: SCHEMA_VERSION,
        run_id: "run-native".into(),
        bilingual: false,
        sources: vec![],
        requirements: vec![Requirement {
            id: "REQ-001".into(),
            title_en: "Discounts".into(),
            title_bn: None,
            statement: "A percentage discount reduces the total.".into(),
            acceptance_criteria: vec![Criterion {
                given: "a total of 200".into(),
                when: "a 10% discount applies".into(),
                then: "the total is 180".into(),
            }],
            priority: Priority::Must,
            source_refs: vec![],
            source_language: SourceLanguage::En,
            open_questions: vec![],
        }],
        contract,
        non_goals: vec![],
        contradictions: vec![],
        flags: vec![],
        quarantined: vec![],
        notes: vec![],
    }
}

fn draft(slug: &str, path: &str, body: &str) -> serde_json::Value {
    json!({"criterion": 1, "slug": slug, "path": path,
        "code": format!("package calc\n\nimport \"testing\"\n\n// [REQ-001 c1]\nfunc Test{}(t *testing.T) {{\n{body}\n}}\n", slug.split('_').map(|w| w[..1].to_uppercase() + &w[1..]).collect::<String>())})
}

#[tokio::test]
async fn native_hidden_tests_are_validated_on_base_and_decide_the_branch() {
    if std::env::var("ATTESTMR_LANG_E2E").ok().as_deref() != Some("1") {
        eprintln!("skipping: set ATTESTMR_LANG_E2E=1");
        return;
    }
    let rt = match detect(ContainerRuntime::Auto).await {
        Ok(rt) => rt,
        Err(e) => {
            eprintln!("skipping: {e}");
            return;
        }
    };
    let sandbox = ContainerSandbox::new(rt);
    let repo = repo();
    let config = SandboxConfig::default();
    let project = ProjectConfig {
        languages: vec![Language::Go],
        test_commands: vec!["go test ./...".into()],
        ..ProjectConfig::default()
    };

    let good = draft(
        "discounts_ten_percent",
        "discount_req001_test.go",
        "\tif got := Discount(200, 10); got != 180 {\n\t\tt.Fatalf(\"got %d\", got)\n\t}",
    );
    // Passes before any change: checks nothing new.
    let stale = draft(
        "adds",
        "add_req001_test.go",
        "\tif Add(1, 2) != 3 {\n\t\tt.Fatal(\"add\")\n\t}",
    );
    // Fails to compile on a name outside the contract.
    let wrong_api = draft(
        "wrong_api",
        "wrong_req001_test.go",
        "\tif Rebate(200) != 180 {\n\t\tt.Fatal(\"rebate\")\n\t}",
    );
    let llm = FakeLlm::new("author-model");
    llm.on_role(
        Role::TestAuthor,
        &json!({"tests": [good, stale.clone(), wrong_api.clone()]}).to_string(),
    );
    for d in [&stale, &wrong_api] {
        llm.on_role(Role::TestAuthor, &json!({"tests": [d]}).to_string());
    }

    let base_dir = tempfile::tempdir().unwrap();
    let base = base_dir.path().join("base");
    let cloned = Command::new("git")
        .args(["clone", "-q", "--branch", "main"])
        .arg(repo.path())
        .arg(&base)
        .output()
        .unwrap();
    assert!(cloned.status.success());
    let runner = NativeProofs::new(&project, &config, Language::Go, "").unwrap();
    let conv = TestConventions {
        language: TestLanguage::Native,
        repo_framework: None,
        fixture_names: vec![],
    };
    let spec = spec();
    let authored = author_suite(
        &spec,
        &AuthorContext {
            provider: &llm,
            judge: None,
            sandbox: &sandbox,
            sandbox_config: &config,
            conventions: &conv,
            native: Some(NativeAuthoring {
                runner: &runner,
                base: &base,
            }),
        },
    )
    .await
    .unwrap();
    let kept: Vec<&str> = authored.tests.iter().map(|t| t.key.as_str()).collect();
    assert_eq!(
        kept,
        ["req001_c1_discounts_ten_percent"],
        "{:#?}",
        authored.dropped
    );
    let reasons: Vec<&str> = authored.dropped.iter().map(|d| d.reason.as_str()).collect();
    assert!(
        reasons
            .iter()
            .any(|r| r.contains("passes on the base branch")),
        "{reasons:?}"
    );
    assert!(
        reasons
            .iter()
            .any(|r| r.contains("other than the missing feature")),
        "{reasons:?}"
    );

    let suite = HiddenSuite {
        run_id: "run-native".into(),
        spec_hash: spec.hash(),
        language: TestLanguage::Native,
        native_language: Some(Language::Go),
        author_model: "author-model".into(),
        tests: authored.tests,
        unverified: vec![],
        dropped: vec![],
    };
    let passed = run_against_branch(
        &suite,
        &spec,
        repo.path(),
        "good",
        &project,
        &sandbox,
        &config,
    )
    .await
    .unwrap();
    assert!(passed.all_passed(), "{passed:#?}");
    let failed = run_against_branch(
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
        !failed.all_passed() && failed.infrastructure_error.is_none(),
        "{failed:#?}"
    );
    let missing = run_against_branch(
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
        !missing.all_passed(),
        "code without the feature fails: {missing:#?}"
    );
}
