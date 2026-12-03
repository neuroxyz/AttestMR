//! Hidden tests in the project's own language and framework, against a real
//! container runtime, for each language: authored tests must fail on the
//! base branch for the missing feature (a stale test and one calling a
//! function nobody promised are dropped), then decide a correct branch from
//! a buggy one and from the base. Needs ATTESTMR_LANG_E2E=1.
#![allow(clippy::unwrap_used, clippy::expect_used)] // Panicking is how a test fails.

use std::path::Path;
use std::process::Command;

use attestmr_core::config::{ContainerRuntime, Language, ProjectConfig, SandboxConfig};
use attestmr_core::{Redactor, Role};
use attestmr_sandbox::{ContainerSandbox, ProxySetup};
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
    let p = dir.join(path);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, text).unwrap();
}

/// One language: its project, the file holding the code, and the three
/// tests an author might write.
struct Case {
    language: Language,
    /// Project files and the base version of `code_path`.
    project: Vec<(&'static str, String)>,
    code_path: &'static str,
    /// The code file with `{discount}` where the new function goes.
    code: &'static str,
    good_fn: &'static str,
    buggy_fn: &'static str,
    /// The contract's name for the function.
    name: &'static str,
    good: (&'static str, String),
    stale: (&'static str, String),
    wrong: (&'static str, String),
}

/// `main` has `add` only; `good` adds a correct discount, `buggy` a wrong one.
fn repo(c: &Case) -> tempfile::TempDir {
    let d = tempfile::tempdir().unwrap();
    let r = d.path();
    git(r, &["init", "-q", "-b", "main"]);
    for (p, t) in &c.project {
        write(r, p, t);
    }
    write(r, c.code_path, &c.code.replace("{discount}", ""));
    git(r, &["add", "-A"]);
    git(r, &["commit", "-q", "-m", "add"]);
    for (branch, f) in [("good", c.good_fn), ("buggy", c.buggy_fn)] {
        git(r, &["checkout", "-q", "-b", branch, "main"]);
        write(r, c.code_path, &c.code.replace("{discount}", f));
        git(r, &["add", "-A"]);
        git(r, &["commit", "-q", "-m", "discount"]);
    }
    git(r, &["checkout", "-q", "main"]);
    d
}

fn spec(name: &str) -> Spec {
    let contract: InterfaceContract = serde_json::from_value(json!({"items": [
        {"kind": "function", "module": "calc", "name": name,
         "signature": format!("{name}(total, pct) -> int"), "params": [], "returns": "int",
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

fn draft(slug: &str, (path, code): &(&'static str, String)) -> serde_json::Value {
    json!({"criterion": 1, "slug": slug, "path": path, "code": code})
}

async fn run_case(c: Case) {
    if std::env::var("ATTESTMR_LANG_E2E").ok().as_deref() != Some("1") {
        eprintln!("skipping: set ATTESTMR_LANG_E2E=1");
        return;
    }
    let config = SandboxConfig {
        runtime: ContainerRuntime::Auto,
        timeout_secs: 1200,
        ..SandboxConfig::default()
    };
    let proxy = std::env::var("ATTESTMR_PROXY_IMAGE").unwrap_or_else(|_| "attestmr:dev".into());
    let sandbox = ContainerSandbox::from_config(&config, Redactor::new())
        .await
        .unwrap()
        .with_proxy(ProxySetup::from_image(proxy));
    let repo = repo(&c);
    let detected = attestmr_analysis::project::detect(repo.path());
    let project = ProjectConfig {
        languages: vec![c.language],
        install_commands: detected.install_commands.clone(),
        build_commands: detected.build_commands.clone(),
        test_commands: detected.test_commands.clone(),
        ..ProjectConfig::default()
    };
    eprintln!(
        "{:?}: install {:?}, test {:?}",
        c.language, project.install_commands, project.test_commands
    );

    let llm = FakeLlm::new("author-model");
    let (good, stale, wrong) = (
        draft("discounts_ten_percent", &c.good),
        draft("adds", &c.stale),
        draft("wrong_api", &c.wrong),
    );
    llm.on_role(
        Role::TestAuthor,
        &json!({"tests": [good, stale.clone(), wrong.clone()]}).to_string(),
    );
    // The retry for each rejected test brings the same test back.
    for d in [&stale, &wrong] {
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
    let runner = NativeProofs::new(&project, &config, c.language, "").unwrap();
    let conv = TestConventions {
        language: TestLanguage::Native,
        repo_framework: None,
        fixture_names: vec![],
    };
    let spec = spec(c.name);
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
        "{:?}: {:#?}",
        c.language,
        authored.dropped
    );
    let reasons: Vec<&str> = authored.dropped.iter().map(|d| d.reason.as_str()).collect();
    assert!(
        reasons
            .iter()
            .any(|r| r.contains("passes on the base branch")),
        "{:?}: {reasons:?}",
        c.language
    );
    assert!(
        reasons
            .iter()
            .any(|r| r.contains("other than the missing feature")
                || r.contains("neither the code nor the contract")),
        "{:?}: {reasons:?}",
        c.language
    );

    let suite = HiddenSuite {
        run_id: "run-native".into(),
        spec_hash: spec.hash(),
        language: TestLanguage::Native,
        native_language: Some(c.language),
        author_model: "author-model".into(),
        tests: authored.tests,
        unverified: vec![],
        dropped: vec![],
    };
    let on = |branch: &'static str| {
        let (suite, spec, project, sandbox, config, repo) =
            (&suite, &spec, &project, &sandbox, &config, repo.path());
        async move {
            run_against_branch(suite, spec, repo, branch, project, sandbox, config)
                .await
                .unwrap()
        }
    };
    let passed = on("good").await;
    assert!(passed.all_passed(), "{:?}: {passed:#?}", c.language);
    let failed = on("buggy").await;
    assert!(
        !failed.all_passed() && failed.infrastructure_error.is_none(),
        "{:?}: {failed:#?}",
        c.language
    );
    let missing = on("main").await;
    assert!(
        !missing.all_passed(),
        "{:?}: code without the feature fails: {missing:#?}",
        c.language
    );
}

#[tokio::test]
async fn go_hidden_tests() {
    let t = |name: &str, body: &str| {
        format!("package calc\n\nimport \"testing\"\n\n// [REQ-001 c1]\nfunc Test{name}(t *testing.T) {{\n{body}\n}}\n")
    };
    run_case(Case {
        language: Language::Go,
        project: vec![("go.mod", "module calc\n\ngo 1.21\n".into())],
        code_path: "calc.go",
        code: "package calc\n\nfunc Add(a, b int) int { return a + b }\n{discount}",
        good_fn: "\nfunc Discount(total, pct int) int { return total - total*pct/100 }\n",
        buggy_fn: "\nfunc Discount(total, pct int) int { return total - pct }\n",
        name: "Discount",
        good: (
            "discount_req001_test.go",
            t(
                "DiscountsTenPercent",
                "\tif got := Discount(200, 10); got != 180 {\n\t\tt.Fatalf(\"got %d\", got)\n\t}",
            ),
        ),
        stale: (
            "add_req001_test.go",
            t("Adds", "\tif Add(1, 2) != 3 {\n\t\tt.Fatal(\"add\")\n\t}"),
        ),
        wrong: (
            "wrong_req001_test.go",
            t(
                "WrongApi",
                "\tif Rebate(200) != 180 {\n\t\tt.Fatal(\"rebate\")\n\t}",
            ),
        ),
    })
    .await;
}

const POM: &str = r#"<project xmlns="http://maven.apache.org/POM/4.0.0"><modelVersion>4.0.0</modelVersion><groupId>com.acme</groupId><artifactId>calc</artifactId><version>1</version>
<properties><maven.compiler.release>21</maven.compiler.release><project.build.sourceEncoding>UTF-8</project.build.sourceEncoding></properties>
<dependencies><dependency><groupId>org.junit.jupiter</groupId><artifactId>junit-jupiter</artifactId><version>5.11.3</version><scope>test</scope></dependency></dependencies>
<build><plugins><plugin><artifactId>maven-surefire-plugin</artifactId><version>3.5.2</version></plugin></plugins></build></project>"#;

#[tokio::test]
async fn java_hidden_tests() {
    let t = |class: &str, body: &str| {
        format!("package com.acme.calc;\n\nimport static org.junit.jupiter.api.Assertions.assertEquals;\nimport org.junit.jupiter.api.Test;\n\nclass {class} {{\n    // [REQ-001 c1]\n    @Test\n    void check() {{\n        {body}\n    }}\n}}\n")
    };
    run_case(Case {
        language: Language::Java,
        project: vec![("pom.xml", POM.into())],
        code_path: "src/main/java/com/acme/calc/Calc.java",
        code: "package com.acme.calc;\n\npublic final class Calc {\n    public static int add(int a, int b) { return a + b; }\n{discount}}\n",
        good_fn: "    public static int discount(int total, int pct) { return total - total * pct / 100; }\n",
        buggy_fn: "    public static int discount(int total, int pct) { return total - pct; }\n",
        name: "discount",
        good: ("src/test/java/com/acme/calc/DiscountReq001Test.java", t("DiscountReq001Test", "assertEquals(180, Calc.discount(200, 10));")),
        stale: ("src/test/java/com/acme/calc/AddReq001Test.java", t("AddReq001Test", "assertEquals(3, Calc.add(1, 2));")),
        wrong: ("src/test/java/com/acme/calc/RebateReq001Test.java", t("RebateReq001Test", "assertEquals(180, Calc.rebate(200));")),
    })
    .await;
}

#[tokio::test]
async fn kotlin_hidden_tests() {
    const GRADLE: &str = "plugins {\n    kotlin(\"jvm\") version \"2.0.21\"\n}\n\nrepositories {\n    mavenCentral()\n}\n\ndependencies {\n    testImplementation(kotlin(\"test\"))\n}\n\nkotlin {\n    jvmToolchain(21)\n}\n\ntasks.test {\n    useJUnitPlatform()\n}\n";
    let t = |class: &str, body: &str| {
        format!("package calc\n\nimport kotlin.test.Test\nimport kotlin.test.assertEquals\n\nclass {class} {{\n    // [REQ-001 c1]\n    @Test\n    fun check() {{\n        {body}\n    }}\n}}\n")
    };
    run_case(Case {
        language: Language::Kotlin,
        project: vec![
            (
                "settings.gradle.kts",
                "rootProject.name = \"calc\"\n".into(),
            ),
            ("build.gradle.kts", GRADLE.into()),
        ],
        code_path: "src/main/kotlin/calc/Calc.kt",
        code: "package calc\n\nfun add(a: Int, b: Int): Int = a + b\n{discount}",
        good_fn: "\nfun discount(total: Int, pct: Int): Int = total - total * pct / 100\n",
        buggy_fn: "\nfun discount(total: Int, pct: Int): Int = total - pct\n",
        name: "discount",
        good: (
            "src/test/kotlin/calc/DiscountReq001Test.kt",
            t("DiscountReq001Test", "assertEquals(180, discount(200, 10))"),
        ),
        stale: (
            "src/test/kotlin/calc/AddReq001Test.kt",
            t("AddReq001Test", "assertEquals(3, add(1, 2))"),
        ),
        wrong: (
            "src/test/kotlin/calc/RebateReq001Test.kt",
            t("RebateReq001Test", "assertEquals(180, rebate(200))"),
        ),
    })
    .await;
}

#[tokio::test]
async fn rust_hidden_tests() {
    let t = |body: &str| format!("// [REQ-001 c1]\n#[test]\nfn check() {{\n    {body}\n}}\n");
    run_case(Case {
        language: Language::Rust,
        project: vec![(
            "Cargo.toml",
            "[package]\nname = \"calc\"\nversion = \"0.1.0\"\nedition = \"2021\"\n".into(),
        )],
        code_path: "src/lib.rs",
        code: "pub fn add(a: i64, b: i64) -> i64 {\n    a + b\n}\n{discount}",
        good_fn:
            "\npub fn discount(total: i64, pct: i64) -> i64 {\n    total - total * pct / 100\n}\n",
        buggy_fn: "\npub fn discount(total: i64, pct: i64) -> i64 {\n    total - pct\n}\n",
        name: "discount",
        good: (
            "tests/discount_req001.rs",
            t("assert_eq!(calc::discount(200, 10), 180);"),
        ),
        stale: ("tests/add_req001.rs", t("assert_eq!(calc::add(1, 2), 3);")),
        wrong: (
            "tests/rebate_req001.rs",
            t("assert_eq!(calc::rebate(200), 180);"),
        ),
    })
    .await;
}

#[tokio::test]
async fn ruby_hidden_tests() {
    let t = |body: &str| {
        format!("require_relative \"../lib/calc\"\n\nRSpec.describe \"REQ-001\" do\n  # [REQ-001 c1]\n  it \"checks\" do\n    {body}\n  end\nend\n")
    };
    run_case(Case {
        language: Language::Ruby,
        project: vec![(
            "Gemfile",
            "source \"https://rubygems.org\"\n\ngem \"rspec\", \"~> 3.13\"\n".into(),
        )],
        code_path: "lib/calc.rb",
        code: "module Calc\n  def self.add(a, b)\n    a + b\n  end\n{discount}end\n",
        good_fn: "\n  def self.discount(total, pct)\n    total - total * pct / 100\n  end\n",
        buggy_fn: "\n  def self.discount(total, pct)\n    total - pct\n  end\n",
        name: "discount",
        good: (
            "spec/discount_req001_spec.rb",
            t("expect(Calc.discount(200, 10)).to eq(180)"),
        ),
        stale: (
            "spec/add_req001_spec.rb",
            t("expect(Calc.add(1, 2)).to eq(3)"),
        ),
        wrong: (
            "spec/rebate_req001_spec.rb",
            t("expect(Calc.rebate(200)).to eq(180)"),
        ),
    })
    .await;
}

#[tokio::test]
async fn php_hidden_tests() {
    let t = |class: &str, body: &str| {
        format!("<?php\n\nuse Calc\\Calc;\nuse PHPUnit\\Framework\\TestCase;\n\nfinal class {class} extends TestCase\n{{\n    // [REQ-001 c1]\n    public function testCheck(): void\n    {{\n        {body}\n    }}\n}}\n")
    };
    run_case(Case {
        language: Language::Php,
        project: vec![(
            "composer.json",
            "{\n  \"require-dev\": {\"phpunit/phpunit\": \"^11.0\"},\n  \"autoload\": {\"psr-4\": {\"Calc\\\\\": \"src/\"}}\n}\n".into(),
        )],
        code_path: "src/Calc.php",
        code: "<?php\n\nnamespace Calc;\n\nfinal class Calc\n{\n    public static function add(int $a, int $b): int\n    {\n        return $a + $b;\n    }\n{discount}}\n",
        good_fn: "\n    public static function discount(int $total, int $pct): int\n    {\n        return intdiv($total * (100 - $pct), 100);\n    }\n",
        buggy_fn: "\n    public static function discount(int $total, int $pct): int\n    {\n        return $total - $pct;\n    }\n",
        name: "discount",
        good: ("tests/DiscountReq001Test.php", t("DiscountReq001Test", "$this->assertSame(180, Calc::discount(200, 10));")),
        stale: ("tests/AddReq001Test.php", t("AddReq001Test", "$this->assertSame(3, Calc::add(1, 2));")),
        wrong: ("tests/RebateReq001Test.php", t("RebateReq001Test", "$this->assertSame(180, Calc::rebate(200));")),
    })
    .await;
}

#[tokio::test]
async fn dart_hidden_tests() {
    let t = |body: &str| {
        format!("import 'package:calc/calc.dart';\nimport 'package:test/test.dart';\n\nvoid main() {{\n  // [REQ-001 c1]\n  test('checks', () {{\n    {body}\n  }});\n}}\n")
    };
    run_case(Case {
        language: Language::Dart,
        project: vec![(
            "pubspec.yaml",
            "name: calc\nenvironment:\n  sdk: ^3.5.0\ndev_dependencies:\n  test: ^1.25.0\n".into(),
        )],
        code_path: "lib/calc.dart",
        code: "int add(int a, int b) => a + b;\n{discount}",
        good_fn: "\nint discount(int total, int pct) => total - total * pct ~/ 100;\n",
        buggy_fn: "\nint discount(int total, int pct) => total - pct;\n",
        name: "discount",
        good: (
            "test/discount_req001_test.dart",
            t("expect(discount(200, 10), equals(180));"),
        ),
        stale: (
            "test/add_req001_test.dart",
            t("expect(add(1, 2), equals(3));"),
        ),
        wrong: (
            "test/rebate_req001_test.dart",
            t("expect(rebate(200), equals(180));"),
        ),
    })
    .await;
}

#[tokio::test]
async fn csharp_hidden_tests() {
    const TESTS: &str = "<Project Sdk=\"Microsoft.NET.Sdk\">\n  <PropertyGroup><TargetFramework>net9.0</TargetFramework><IsPackable>false</IsPackable></PropertyGroup>\n  <ItemGroup>\n    <PackageReference Include=\"Microsoft.NET.Test.Sdk\" Version=\"17.11.1\" />\n    <PackageReference Include=\"xunit\" Version=\"2.9.2\" />\n    <PackageReference Include=\"xunit.runner.visualstudio\" Version=\"2.8.2\" />\n  </ItemGroup>\n  <ItemGroup><ProjectReference Include=\"../Calc/Calc.csproj\" /></ItemGroup>\n</Project>\n";
    let t = |class: &str, body: &str| {
        format!("using Xunit;\n\nnamespace Calc.Tests;\n\npublic class {class}\n{{\n    // [REQ-001 c1]\n    [Fact]\n    public void Check()\n    {{\n        {body}\n    }}\n}}\n")
    };
    run_case(Case {
        language: Language::Csharp,
        project: vec![
            ("Calc/Calc.csproj", "<Project Sdk=\"Microsoft.NET.Sdk\">\n  <PropertyGroup><TargetFramework>net9.0</TargetFramework></PropertyGroup>\n</Project>\n".into()),
            ("Calc.Tests/Calc.Tests.csproj", TESTS.into()),
            ("Calc.Tests/AddTests.cs", "using Xunit;\n\nnamespace Calc.Tests;\n\npublic class AddTests\n{\n    [Fact]\n    public void Adds() => Assert.Equal(3, Calc.Pricing.Add(1, 2));\n}\n".into()),
        ],
        code_path: "Calc/Pricing.cs",
        code: "namespace Calc;\n\npublic static class Pricing\n{\n    public static int Add(int a, int b) => a + b;\n{discount}}\n",
        good_fn: "    public static int Discount(int total, int pct) => total - total * pct / 100;\n",
        buggy_fn: "    public static int Discount(int total, int pct) => total - pct;\n",
        name: "Discount",
        good: ("Calc.Tests/DiscountReq001Test.cs", t("DiscountReq001Test", "Assert.Equal(180, Calc.Pricing.Discount(200, 10));")),
        stale: ("Calc.Tests/AddReq001Test.cs", t("AddReq001Test", "Assert.Equal(3, Calc.Pricing.Add(1, 2));")),
        wrong: ("Calc.Tests/RebateReq001Test.cs", t("RebateReq001Test", "Assert.Equal(180, Calc.Pricing.Rebate(200));")),
    })
    .await;
}

#[tokio::test]
async fn swift_hidden_tests() {
    let t = |class: &str, body: &str| {
        format!("import XCTest\n@testable import Calc\n\nfinal class {class}: XCTestCase {{\n    // [REQ-001 c1]\n    func testCheck() {{\n        {body}\n    }}\n}}\n")
    };
    run_case(Case {
        language: Language::Swift,
        project: vec![
            ("Package.swift", "// swift-tools-version:5.9\nimport PackageDescription\n\nlet package = Package(\n    name: \"Calc\",\n    targets: [\n        .target(name: \"Calc\"),\n        .testTarget(name: \"CalcTests\", dependencies: [\"Calc\"]),\n    ]\n)\n".into()),
            ("Tests/CalcTests/AddTests.swift", "import XCTest\n@testable import Calc\n\nfinal class AddTests: XCTestCase {\n    func testAdds() {\n        XCTAssertEqual(add(1, 2), 3)\n    }\n}\n".into()),
        ],
        code_path: "Sources/Calc/Calc.swift",
        code: "public func add(_ a: Int, _ b: Int) -> Int { a + b }\n{discount}",
        good_fn: "\npublic func discount(_ total: Int, _ pct: Int) -> Int { total - total * pct / 100 }\n",
        buggy_fn: "\npublic func discount(_ total: Int, _ pct: Int) -> Int { total - pct }\n",
        name: "discount",
        good: ("Tests/CalcTests/DiscountReq001Tests.swift", t("DiscountReq001Tests", "XCTAssertEqual(discount(200, 10), 180)")),
        stale: ("Tests/CalcTests/AddReq001Tests.swift", t("AddReq001Tests", "XCTAssertEqual(add(1, 2), 3)")),
        wrong: ("Tests/CalcTests/RebateReq001Tests.swift", t("RebateReq001Tests", "XCTAssertEqual(rebate(200), 180)")),
    })
    .await;
}
