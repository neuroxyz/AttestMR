//! Review proofs written in the project's own language, built and run with
//! its own toolchain. Needs a container runtime and ATTESTMR_LANG_E2E=1.
#![allow(clippy::unwrap_used, clippy::expect_used)] // Panicking is how a test fails.

use std::path::Path;

use attestmr_core::config::{ContainerRuntime, Language, ProjectConfig, SandboxConfig};
use attestmr_core::Redactor;
use attestmr_review::model::Proof;
use attestmr_review::native_proof::NativeSet;
use attestmr_review::verify::{ProofRunner, Revision, RunOutcome, SandboxRunner};
use attestmr_sandbox::{ContainerSandbox, ProxySetup};
use attestmr_spec::hidden::TestLanguage;

fn write(root: &Path, files: &[(&str, &str)]) {
    for (p, t) in files {
        let path = root.join(p);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, t).unwrap();
    }
}

const POM: &str = r#"<project xmlns="http://maven.apache.org/POM/4.0.0"><modelVersion>4.0.0</modelVersion><groupId>com.acme</groupId><artifactId>orders</artifactId><version>1</version>
<properties><maven.compiler.release>21</maven.compiler.release><project.build.sourceEncoding>UTF-8</project.build.sourceEncoding></properties>
<dependencies><dependency><groupId>org.junit.jupiter</groupId><artifactId>junit-jupiter</artifactId><version>5.11.3</version><scope>test</scope></dependency></dependencies>
<build><plugins><plugin><artifactId>maven-surefire-plugin</artifactId><version>3.5.2</version></plugin></plugins></build></project>"#;

fn pricing(discount: &str) -> String {
    format!("package com.acme.orders;\n\npublic class Pricing {{\n    public long total(long amount, boolean member) {{\n        return member ? amount - amount {discount} : amount;\n    }}\n}}\n")
}

const PROOF: &str = "package com.acme.orders;\n\nimport static org.junit.jupiter.api.Assertions.assertEquals;\nimport org.junit.jupiter.api.Test;\n\nclass MemberDiscountProofTest {\n    @Test\n    void membersGetTenPercentOff() {\n        assertEquals(90, new Pricing().total(100, true));\n    }\n}\n";

async fn sandbox() -> ContainerSandbox {
    let config = SandboxConfig {
        runtime: ContainerRuntime::Auto,
        timeout_secs: 900,
        ..SandboxConfig::default()
    };
    let proxy = std::env::var("ATTESTMR_PROXY_IMAGE").unwrap_or_else(|_| "attestmr:dev".into());
    ContainerSandbox::from_config(&config, Redactor::new())
        .await
        .unwrap()
        .with_proxy(ProxySetup::from_image(proxy))
}

#[tokio::test]
async fn a_junit_proof_fails_on_the_change_and_passes_on_the_base() {
    if std::env::var("ATTESTMR_LANG_E2E").as_deref() != Ok("1") {
        eprintln!("skipping: set ATTESTMR_LANG_E2E=1");
        return;
    }
    let (base, head) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    write(
        base.path(),
        &[
            ("pom.xml", POM),
            (
                "src/main/java/com/acme/orders/Pricing.java",
                &pricing("/ 10"),
            ),
        ],
    );
    write(
        head.path(),
        &[
            ("pom.xml", POM),
            (
                "src/main/java/com/acme/orders/Pricing.java",
                &pricing("/ 100"),
            ),
        ],
    );
    let detected = attestmr_analysis::project::detect(head.path());
    let project = ProjectConfig {
        languages: vec![Language::Java],
        install_commands: detected.install_commands.clone(),
        ..ProjectConfig::default()
    };
    let config = SandboxConfig {
        runtime: ContainerRuntime::Auto,
        timeout_secs: 900,
        ..SandboxConfig::default()
    };
    let sb = sandbox().await;
    let native = NativeSet::for_project(&project, &config)
        .unwrap()
        .expect("Java uses native proofs");
    let runner = SandboxRunner {
        sandbox: &sb,
        config: &config,
        language: TestLanguage::Python,
        head: head.path().into(),
        base: base.path().into(),
        native: Some(&native),
    };
    let proof = Proof::FailingTest {
        language: "java".into(),
        code: PROOF.into(),
        path: Some("src/test/java/com/acme/orders/MemberDiscountProofTest.java".into()),
    };
    let on_head = runner.run(&proof, Revision::Head).await;
    let on_base = runner.run(&proof, Revision::Base).await;
    eprintln!("head: {on_head:?}\nbase: {on_base:?}");
    assert_eq!(on_head, RunOutcome::Reproduced);
    assert_eq!(
        on_base,
        RunOutcome::NotReproduced,
        "a regression: passes on base"
    );
    // A proof that does not compile is a broken proof, not a defect.
    let broken = Proof::FailingTest {
        language: "java".into(),
        code: PROOF.replace(
            "new Pricing().total(100, true)",
            "new Pricing().totl(100, true)",
        ),
        path: Some("src/test/java/com/acme/orders/BrokenProofTest.java".into()),
    };
    let b = runner.run(&broken, Revision::Head).await;
    eprintln!("broken: {b:?}");
    assert!(
        matches!(b, RunOutcome::SyntaxError(ref e) if e.contains("totl")),
        "{b:?}"
    );
    // The proof file is gone again: the checkout is shared by all proofs.
    let again = runner.run(&proof, Revision::Head).await;
    assert_eq!(again, RunOutcome::Reproduced);
}

#[tokio::test]
async fn a_go_proof_runs_in_the_package() {
    if std::env::var("ATTESTMR_LANG_E2E").as_deref() != Ok("1") {
        eprintln!("skipping: set ATTESTMR_LANG_E2E=1");
        return;
    }
    let (base, head) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let src = |op: &str| {
        format!("package orders\n\nfunc Total(xs []int) int {{\n\tt := 0\n\tfor _, x := range xs {{\n\t\tt {op} x\n\t}}\n\treturn t\n}}\n")
    };
    write(
        base.path(),
        &[
            ("go.mod", "module example.com/shop\n\ngo 1.22\n"),
            ("orders/orders.go", &src("+=")),
        ],
    );
    write(
        head.path(),
        &[
            ("go.mod", "module example.com/shop\n\ngo 1.22\n"),
            ("orders/orders.go", &src("-=")),
        ],
    );
    let project = ProjectConfig {
        languages: vec![Language::Go],
        ..ProjectConfig::default()
    };
    let config = SandboxConfig {
        runtime: ContainerRuntime::Auto,
        timeout_secs: 600,
        ..SandboxConfig::default()
    };
    let sb = sandbox().await;
    let native = NativeSet::for_project(&project, &config).unwrap().unwrap();
    let runner = SandboxRunner {
        sandbox: &sb,
        config: &config,
        language: TestLanguage::Python,
        head: head.path().into(),
        base: base.path().into(),
        native: Some(&native),
    };
    let proof = Proof::FailingTest {
        language: "go".into(),
        code: "package orders\n\nimport \"testing\"\n\nfunc TestTotalAdds(t *testing.T) {\n\tif got := Total([]int{2, 3}); got != 5 {\n\t\tt.Fatalf(\"got %d\", got)\n\t}\n}\n".into(),
        path: Some("orders/total_proof_test.go".into()),
    };
    assert_eq!(
        runner.run(&proof, Revision::Head).await,
        RunOutcome::Reproduced
    );
    assert_eq!(
        runner.run(&proof, Revision::Base).await,
        RunOutcome::NotReproduced
    );
}

#[tokio::test]
async fn a_proof_runs_in_its_own_monorepo_component() {
    use attestmr_core::config::ComponentConfig;
    if std::env::var("ATTESTMR_LANG_E2E").as_deref() != Ok("1") {
        eprintln!("skipping: set ATTESTMR_LANG_E2E=1");
        return;
    }
    let (base, head) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let src = |op: &str| {
        format!("package orders\n\nfunc Total(xs []int) int {{\n\tt := 0\n\tfor _, x := range xs {{\n\t\tt {op} x\n\t}}\n\treturn t\n}}\n")
    };
    for (dir, op) in [(base.path(), "+="), (head.path(), "-=")] {
        write(
            dir,
            &[
                (
                    "services/orders/go.mod",
                    "module example.com/orders\n\ngo 1.22\n",
                ),
                ("services/orders/orders/orders.go", &src(op)),
                ("tools/report.py", "print('report')\n"),
            ],
        );
    }
    let project = ProjectConfig {
        languages: vec![Language::Python],
        components: vec![ComponentConfig {
            name: "orders".into(),
            path: "services/orders".into(),
            languages: vec![Language::Go],
            install_commands: vec![],
            build_commands: vec!["go build ./...".into()],
            test_commands: vec!["go test ./...".into()],
            lint_commands: vec![],
            serve_command: None,
            serve_port: None,
            cli_command: None,
            coverage_command: None,
            coverage_report: None,
            coverage_format: None,
            env: Default::default(),
            companion: None,
        }],
        ..ProjectConfig::default()
    };
    let config = SandboxConfig {
        runtime: ContainerRuntime::Auto,
        timeout_secs: 600,
        ..SandboxConfig::default()
    };
    let sb = sandbox().await;
    let native = NativeSet::for_project(&project, &config).unwrap().unwrap();
    let runner = SandboxRunner {
        sandbox: &sb,
        config: &config,
        language: TestLanguage::Python,
        head: head.path().into(),
        base: base.path().into(),
        native: Some(&native),
    };
    let proof = Proof::FailingTest {
        language: "go".into(),
        code: "package orders\n\nimport \"testing\"\n\nfunc TestTotalAdds(t *testing.T) {\n\tif got := Total([]int{2, 3}); got != 5 {\n\t\tt.Fatalf(\"got %d\", got)\n\t}\n}\n".into(),
        path: Some("services/orders/orders/total_proof_test.go".into()),
    };
    let h = runner.run(&proof, Revision::Head).await;
    let b = runner.run(&proof, Revision::Base).await;
    eprintln!("monorepo head: {h:?}\nmonorepo base: {b:?}");
    assert_eq!(h, RunOutcome::Reproduced);
    assert_eq!(b, RunOutcome::NotReproduced);
}
