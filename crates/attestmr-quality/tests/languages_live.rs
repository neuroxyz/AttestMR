//! Each language's detected install, build and test commands, run for real
//! in the sandbox: install with registry access through the egress proxy,
//! everything else offline. Pulls large images and uses the network, so it
//! only runs with ATTESTMR_LANG_E2E=1 (and ATTESTMR_LANG_ONLY=go,java,... to
//! pick some). The proxy image defaults to attestmr:dev.
#![allow(clippy::unwrap_used, clippy::expect_used)] // Panicking is how a test fails.

use std::path::Path;

use attestmr_core::config::{ContainerRuntime, Language, ProjectConfig, SandboxConfig};
use attestmr_core::Redactor;
use attestmr_quality::visible::run_visible;
use attestmr_sandbox::{ContainerSandbox, ProxySetup};

fn sample(lang: &str) -> Vec<(&'static str, &'static str)> {
    match lang {
        "go" => vec![
            ("go.mod", "module example.com/cart\n\ngo 1.22\n\nrequire github.com/google/go-cmp v0.6.0\n"),
            ("go.sum", "github.com/google/go-cmp v0.6.0 h1:ofyhxvXcZhMsU5ulbFiLKl/XBFqE1GSq7atu8tAmTRI=\ngithub.com/google/go-cmp v0.6.0/go.mod h1:17dUlkBOakJ0+DkrSSNjCkIjxS6bF9zb3elmeNGIjoY=\n"),
            ("cart.go", "package cart\n\nfunc Total(xs []int) int {\n\tt := 0\n\tfor _, x := range xs {\n\t\tt += x\n\t}\n\treturn t\n}\n"),
            ("cart_test.go", "package cart\n\nimport (\n\t\"testing\"\n\n\t\"github.com/google/go-cmp/cmp\"\n)\n\nfunc TestTotal(t *testing.T) {\n\tif d := cmp.Diff(3, Total([]int{1, 2})); d != \"\" {\n\t\tt.Error(d)\n\t}\n}\n"),
        ],
        "java" => vec![
            ("pom.xml", r#"<project xmlns="http://maven.apache.org/POM/4.0.0"><modelVersion>4.0.0</modelVersion><groupId>com.acme</groupId><artifactId>cart</artifactId><version>1</version>
<properties><maven.compiler.release>21</maven.compiler.release><project.build.sourceEncoding>UTF-8</project.build.sourceEncoding></properties>
<dependencies><dependency><groupId>org.junit.jupiter</groupId><artifactId>junit-jupiter</artifactId><version>5.11.3</version><scope>test</scope></dependency></dependencies>
<build><plugins><plugin><artifactId>maven-surefire-plugin</artifactId><version>3.5.2</version></plugin></plugins></build></project>"#),
            ("src/main/java/com/acme/Cart.java", "package com.acme;\npublic class Cart { public static int total(int... xs) { int t = 0; for (int x : xs) t += x; return t; } }\n"),
            ("src/test/java/com/acme/CartTest.java", "package com.acme;\nimport static org.junit.jupiter.api.Assertions.assertEquals;\nimport org.junit.jupiter.api.Test;\nclass CartTest { @Test void total() { assertEquals(3, Cart.total(1, 2)); } }\n"),
        ],
        "php" => vec![
            ("composer.json", r#"{"autoload": {"psr-4": {"App\\": "src/"}}, "require-dev": {"phpunit/phpunit": "^11.4"}}"#),
            ("phpunit.xml", r#"<phpunit bootstrap="vendor/autoload.php"><testsuites><testsuite name="unit"><directory>tests</directory></testsuite></testsuites></phpunit>"#),
            ("src/Cart.php", "<?php\nnamespace App;\nfinal class Cart { public static function total(int ...$xs): int { return array_sum($xs); } }\n"),
            ("tests/CartTest.php", "<?php\nuse App\\Cart;\nuse PHPUnit\\Framework\\TestCase;\nfinal class CartTest extends TestCase { public function testTotal(): void { $this->assertSame(3, Cart::total(1, 2)); } }\n"),
        ],
        "csharp" => vec![
            ("Cart.Tests/Cart.Tests.csproj", r#"<Project Sdk="Microsoft.NET.Sdk"><PropertyGroup><TargetFramework>net9.0</TargetFramework><IsPackable>false</IsPackable></PropertyGroup>
<ItemGroup><PackageReference Include="Microsoft.NET.Test.Sdk" Version="17.12.0" /><PackageReference Include="xunit" Version="2.9.2" /><PackageReference Include="xunit.runner.visualstudio" Version="2.8.2" /></ItemGroup></Project>"#),
            ("Cart.Tests/CartTests.cs", "using Xunit;\npublic class CartTests { [Fact] public void Total() => Assert.Equal(3, 1 + 2); }\n"),
        ],
        "ruby" => vec![
            ("Gemfile", "source \"https://rubygems.org\"\ngem \"rspec\", \"~> 3.13\"\n"),
            ("lib/cart.rb", "module Cart\n  def self.total(*xs) = xs.sum\nend\n"),
            ("spec/cart_spec.rb", "require_relative \"../lib/cart\"\nRSpec.describe Cart do\n  it \"sums\" do\n    expect(Cart.total(1, 2)).to eq(3)\n  end\nend\n"),
        ],
        "dart" => vec![
            ("pubspec.yaml", "name: cart\nenvironment:\n  sdk: ^3.5.0\ndev_dependencies:\n  test: ^1.25.0\n"),
            ("lib/cart.dart", "int total(List<int> xs) => xs.fold(0, (a, b) => a + b);\n"),
            ("test/cart_test.dart", "import 'package:cart/cart.dart';\nimport 'package:test/test.dart';\n\nvoid main() {\n  test('sums', () => expect(total([1, 2]), 3));\n}\n"),
        ],
        "kotlin" => vec![
            ("settings.gradle.kts", "rootProject.name = \"cart\"\n"),
            ("build.gradle.kts", "plugins { kotlin(\"jvm\") version \"2.0.21\" }\nrepositories { mavenCentral() }\ndependencies { testImplementation(kotlin(\"test\")) }\ntasks.test { useJUnitPlatform() }\nkotlin { jvmToolchain(21) }\n"),
            ("src/main/kotlin/Cart.kt", "fun total(vararg xs: Int) = xs.sum()\n"),
            ("src/test/kotlin/CartTest.kt", "import kotlin.test.Test\nimport kotlin.test.assertEquals\nclass CartTest { @Test fun sums() = assertEquals(3, total(1, 2)) }\n"),
        ],
        "swift" => vec![
            ("Package.swift", "// swift-tools-version:5.10\nimport PackageDescription\nlet package = Package(name: \"Cart\", targets: [.target(name: \"Cart\"), .testTarget(name: \"CartTests\", dependencies: [\"Cart\"])])\n"),
            ("Sources/Cart/Cart.swift", "public func total(_ xs: [Int]) -> Int { xs.reduce(0, +) }\n"),
            ("Tests/CartTests/CartTests.swift", "import XCTest\n@testable import Cart\nfinal class CartTests: XCTestCase { func testTotal() { XCTAssertEqual(total([1, 2]), 3) } }\n"),
        ],
        "cpp" => vec![
            ("CMakeLists.txt", "cmake_minimum_required(VERSION 3.20)\nproject(cart CXX)\nenable_testing()\nfind_package(GTest REQUIRED)\nadd_executable(cart_test cart_test.cc)\ntarget_link_libraries(cart_test GTest::gtest_main)\nadd_test(NAME cart_test COMMAND cart_test)\n"),
            ("cart_test.cc", "#include <gtest/gtest.h>\nint total(int a, int b) { return a + b; }\nTEST(Cart, Total) { EXPECT_EQ(total(1, 2), 3); }\n"),
        ],
        _ => vec![],
    }
}

#[tokio::test]
async fn detected_commands_install_build_and_test_each_language() {
    if std::env::var("ATTESTMR_LANG_E2E").as_deref() != Ok("1") {
        eprintln!("skipping: set ATTESTMR_LANG_E2E=1");
        return;
    }
    let only: Vec<String> = std::env::var("ATTESTMR_LANG_ONLY")
        .map(|s| s.split(',').map(String::from).collect())
        .unwrap_or_else(|_| {
            [
                "go", "java", "kotlin", "php", "csharp", "ruby", "dart", "swift", "cpp",
            ]
            .map(String::from)
            .to_vec()
        });
    let mut sandbox_config = SandboxConfig {
        runtime: ContainerRuntime::Auto,
        timeout_secs: 900,
        ..SandboxConfig::default()
    };
    sandbox_config.images.insert(
        Language::Cpp,
        std::env::var("ATTESTMR_CPP_IMAGE").unwrap_or_else(|_| "attestmr-sandbox-cpp:dev".into()),
    );
    let proxy = std::env::var("ATTESTMR_PROXY_IMAGE").unwrap_or_else(|_| "attestmr:dev".into());
    let sandbox = ContainerSandbox::from_config(&sandbox_config, Redactor::new())
        .await
        .unwrap()
        .with_proxy(ProxySetup::from_image(proxy));
    let mut failures = Vec::new();
    for lang in &only {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path();
        for (path, text) in sample(lang) {
            let p = repo.join(path);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, text).unwrap();
        }
        git(repo, &["init", "-q", "-b", "main"]);
        git(repo, &["add", "-A"]);
        git(
            repo,
            &[
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@example.com",
                "commit",
                "-qm",
                "init",
            ],
        );
        let detected = attestmr_analysis::project::detect(repo);
        let project = ProjectConfig {
            languages: detected.languages.clone(),
            install_commands: detected.install_commands.clone(),
            build_commands: detected.build_commands.clone(),
            test_commands: detected.test_commands.clone(),
            ..ProjectConfig::default()
        };
        let started = std::time::Instant::now();
        let run = run_visible(
            repo,
            "main",
            &project,
            &sandbox,
            &sandbox_config,
            &Redactor::new(),
            &[],
        )
        .await
        .unwrap();
        let summary: Vec<String> = run
            .commands
            .iter()
            .map(|c| {
                format!(
                    "{:?} `{}` -> {}",
                    c.kind,
                    c.command,
                    if c.passed { "ok" } else { "FAILED" }
                )
            })
            .collect();
        eprintln!(
            "== {lang} ({:?}, {}s)\n  {}",
            detected.languages,
            started.elapsed().as_secs(),
            summary.join("\n  ")
        );
        let tests_ran = run
            .commands
            .iter()
            .any(|c| c.kind == attestmr_quality::visible::CommandKind::Test);
        for c in run
            .commands
            .iter()
            .filter(|c| c.kind == attestmr_quality::visible::CommandKind::Test)
        {
            // The lines where each runner reports how many tests ran.
            let counts: Vec<&str> = c
                .tail
                .lines()
                .filter(|l| {
                    let l = l.to_ascii_lowercase();
                    [
                        "tests run",
                        "passed",
                        "examples,",
                        "tests,",
                        "test result",
                        "all tests",
                        "ok  ",
                        "executed",
                    ]
                    .iter()
                    .any(|k| l.contains(k))
                })
                .collect();
            if counts.is_empty() {
                let last: Vec<&str> = c.tail.lines().rev().take(4).collect();
                eprintln!("  last lines: {}", last.join(" | "));
            } else {
                eprintln!("  counts: {}", counts.join(" | "));
            }
        }
        if !run.passed() || !tests_ran {
            let tail = run
                .commands
                .iter()
                .filter(|c| !c.passed)
                .map(|c| c.tail.clone())
                .collect::<Vec<_>>()
                .join("\n");
            eprintln!("{tail}");
            failures.push(lang.clone());
        }
    }
    assert!(failures.is_empty(), "failed: {failures:?}");
}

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
async fn builtin_mutants_in_tested_code_die_and_in_untested_code_survive() {
    use attestmr_quality::builtin_mutation::{candidates, status};
    use attestmr_quality::mutation::MutantStatus;
    if std::env::var("ATTESTMR_LANG_E2E").as_deref() != Ok("1") {
        eprintln!("skipping: set ATTESTMR_LANG_E2E=1");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let work = dir.path();
    std::fs::write(work.join("go.mod"), "module example.com/fee\n\ngo 1.22\n").unwrap();
    let src = "package fee\n\nfunc Fee(total int, days int) int {\n\tif days > 30 {\n\t\treturn total / 5\n\t}\n\treturn total * 2 / 100\n}\n\nfunc Add(a int, b int) int {\n\treturn a + b\n}\n";
    std::fs::write(work.join("fee.go"), src).unwrap();
    // Add is tested; Fee's late branch is not.
    std::fs::write(work.join("fee_test.go"), "package fee\n\nimport \"testing\"\n\nfunc TestAdd(t *testing.T) {\n\tif Add(2, 3) != 5 {\n\t\tt.Fatal(\"add\")\n\t}\n}\n").unwrap();
    let config = SandboxConfig {
        runtime: ContainerRuntime::Auto,
        timeout_secs: 300,
        ..SandboxConfig::default()
    };
    let sandbox = ContainerSandbox::from_config(&config, Redactor::new())
        .await
        .unwrap();
    let env = attestmr_core::languages::sandbox_env(&[Language::Go]);
    let mut verdicts = Vec::new();
    for c in candidates("fee.go", src, &[4, 11].into()) {
        std::fs::write(work.join("fee.go"), &c.mutated).unwrap();
        let out = attestmr_sandbox::Sandbox::run(
            &sandbox,
            &attestmr_sandbox::SandboxSpec {
                image: config.images[&Language::Go].clone(),
                command: vec!["sh".into(), "-c".into(), "go test ./...".into()],
                workdir: work.to_path_buf(),
                env: env.clone(),
                network: attestmr_sandbox::Network::Off,
                limits: attestmr_sandbox::Limits::from_config(&config),
                output_limit: 64 * 1024,
                mounts: vec![],
                docker: None,
            },
        )
        .await
        .unwrap();
        let st = status(
            Language::Go,
            out.success(),
            out.timed_out,
            &format!("{}{}", out.stdout, out.stderr),
        );
        eprintln!("line {} {} -> {st:?}", c.line, c.description);
        verdicts.push((c.line, st));
    }
    std::fs::write(work.join("fee.go"), src).unwrap();
    assert_eq!(
        verdicts,
        vec![(4, MutantStatus::Survived), (11, MutantStatus::Killed)]
    );
}

#[tokio::test]
async fn refactors_that_keep_behaviour_pass_and_ones_that_change_it_are_caught() {
    use attestmr_quality::equivalence::{check, Verdict};
    if std::env::var("ATTESTMR_LANG_E2E").as_deref() != Ok("1") {
        eprintln!("skipping: set ATTESTMR_LANG_E2E=1");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let r = dir.path();
    let commit = |files: &[(&str, &str)], branch: Option<&str>| {
        if let Some(b) = branch {
            git(r, &["checkout", "-q", "-B", b, "main"]);
        }
        for (p, t) in files {
            let path = r.join(p);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, t).unwrap();
        }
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
                "c",
            ],
        );
    };
    git(r, &["init", "-q", "-b", "main"]);
    commit(&[
        ("src/cart.py", "def total(xs: list[int], discount: int) -> int:\n    return sum(xs) - discount\n"),
        ("web/cart.ts", "export function label(n: number): string {\n  return n === 1 ? \"1 item\" : `${n} items`;\n}\n"),
    ], None);
    // Same behaviour, different code.
    commit(&[
        ("src/cart.py", "def total(xs: list[int], discount: int) -> int:\n    t = 0\n    for x in xs:\n        t += x\n    return t - discount\n"),
        ("web/cart.ts", "export function label(n: number): string {\n  if (n === 1) return \"1 item\";\n  return `${n} items`;\n}\n"),
    ], Some("good"));
    // \"Refactors\" that change behaviour on some inputs.
    commit(&[
        ("src/cart.py", "def total(xs: list[int], discount: int) -> int:\n    return max(sum(xs) - discount, 0)\n"),
        ("web/cart.ts", "export function label(n: number): string {\n  return n <= 1 ? \"1 item\" : `${n} items`;\n}\n"),
    ], Some("bad"));

    let config = SandboxConfig {
        runtime: ContainerRuntime::Auto,
        timeout_secs: 300,
        ..SandboxConfig::default()
    };
    let sandbox = ContainerSandbox::from_config(&config, Redactor::new())
        .await
        .unwrap();
    let project = ProjectConfig::default();
    let good = check(r, "main", "good", &project, &sandbox, &config, 150)
        .await
        .unwrap();
    eprintln!("good: {good:?}");
    assert_eq!(good.len(), 2);
    assert!(
        good.iter()
            .all(|f| matches!(f.verdict, Verdict::Same { inputs: 150 })),
        "{good:?}"
    );
    let bad = check(r, "main", "bad", &project, &sandbox, &config, 150)
        .await
        .unwrap();
    eprintln!("bad: {bad:?}");
    assert!(
        bad.iter()
            .all(|f| matches!(f.verdict, Verdict::Changed { .. })),
        "{bad:?}"
    );
}

#[tokio::test]
async fn migrations_are_run_on_postgres() {
    migrations_on(attestmr_quality::migration_proof::Engine::Postgres).await;
}

#[tokio::test]
async fn migrations_are_run_on_mysql() {
    migrations_on(attestmr_quality::migration_proof::Engine::Mysql).await;
}

#[tokio::test]
async fn migrations_are_run_on_sqlite() {
    migrations_on(attestmr_quality::migration_proof::Engine::Sqlite).await;
}

/// Running Microsoft's image accepts its licence, so this needs
/// ATTESTMR_ACCEPT_MSSQL_LICENSE=1 as well.
#[tokio::test]
async fn sql_server_migrations_round_trip_or_lose_data() {
    use attestmr_quality::migration_proof::{prove, Engine, Migration, MigrationVerdict};
    if std::env::var("ATTESTMR_LANG_E2E").as_deref() != Ok("1")
        || std::env::var("ATTESTMR_ACCEPT_MSSQL_LICENSE").as_deref() != Ok("1")
    {
        eprintln!("skipping: set ATTESTMR_LANG_E2E=1 and ATTESTMR_ACCEPT_MSSQL_LICENSE=1");
        return;
    }
    let config = SandboxConfig {
        runtime: ContainerRuntime::Auto,
        timeout_secs: 600,
        memory_mb: 3072,
        ..SandboxConfig::default()
    };
    let sandbox = ContainerSandbox::from_config(&config, Redactor::new())
        .await
        .unwrap();
    let engine = Engine::SqlServer;
    let earlier = vec![Migration {
        name: "V1__users.sql".into(),
        up: "CREATE TABLE users (id int PRIMARY KEY, name nvarchar(100) NOT NULL, email nvarchar(200));".into(),
        down: Some("DROP TABLE users;".into()),
    }];
    let m = |up: &str, down: &str| Migration {
        name: "V2__x.sql".into(),
        up: up.into(),
        down: Some(down.into()),
    };
    let run = |mig: Migration| {
        let (sandbox, config, earlier) = (&sandbox, &config, &earlier);
        async move {
            prove(
                sandbox,
                config,
                engine,
                engine.default_image(),
                earlier,
                &mig,
            )
            .await
            .unwrap()
        }
    };
    let ok = run(m(
        "ALTER TABLE users ADD nickname nvarchar(50);",
        "ALTER TABLE users DROP COLUMN nickname;",
    ))
    .await;
    assert_eq!(ok, MigrationVerdict::RoundTrips);
    let lossy = run(m(
        "ALTER TABLE users DROP COLUMN email;",
        "ALTER TABLE users ADD email nvarchar(200);",
    ))
    .await;
    assert_eq!(
        lossy,
        MigrationVerdict::DataLost {
            tables: vec!["users".into()]
        }
    );
    let fails = run(m(
        "ALTER TABLE users ADD region nvarchar(10) NOT NULL;",
        "ALTER TABLE users DROP COLUMN region;",
    ))
    .await;
    assert!(
        matches!(fails, MigrationVerdict::UpFails { ref error } if error.to_lowercase().contains("null")),
        "{fails:?}"
    );
}

async fn migrations_on(engine: attestmr_quality::migration_proof::Engine) {
    use attestmr_quality::migration_proof::{prove, Engine, Migration, MigrationVerdict};
    if std::env::var("ATTESTMR_LANG_E2E").as_deref() != Ok("1") {
        eprintln!("skipping: set ATTESTMR_LANG_E2E=1");
        return;
    }
    let config = SandboxConfig {
        runtime: ContainerRuntime::Auto,
        timeout_secs: 300,
        ..SandboxConfig::default()
    };
    let sandbox = ContainerSandbox::from_config(&config, Redactor::new())
        .await
        .unwrap();
    let earlier = vec![Migration {
        name: "001_users.up.sql".into(),
        up: "CREATE TABLE users (id int PRIMARY KEY, name text NOT NULL, email text);".into(),
        down: Some("DROP TABLE users;".into()),
    }];
    let m = |up: &str, down: Option<&str>| Migration {
        name: "002.up.sql".into(),
        up: up.into(),
        down: down.map(String::from),
    };
    let image = engine.default_image();

    let ok = prove(
        &sandbox,
        &config,
        engine,
        image,
        &earlier,
        &m(
            "ALTER TABLE users ADD COLUMN nickname text;",
            Some("ALTER TABLE users DROP COLUMN nickname;"),
        ),
    )
    .await
    .unwrap();
    eprintln!("add nullable column: {ok:?}");
    assert_eq!(ok, MigrationVerdict::RoundTrips);

    let lossy = prove(
        &sandbox,
        &config,
        engine,
        image,
        &earlier,
        &m(
            "ALTER TABLE users DROP COLUMN email;",
            Some("ALTER TABLE users ADD COLUMN email text;"),
        ),
    )
    .await
    .unwrap();
    eprintln!("drop column: {lossy:?}");
    assert_eq!(
        lossy,
        MigrationVerdict::DataLost {
            tables: vec!["users".into()]
        }
    );

    let fails = prove(
        &sandbox,
        &config,
        engine,
        image,
        &earlier,
        &m(
            "ALTER TABLE users ADD COLUMN region text NOT NULL;",
            Some("ALTER TABLE users DROP COLUMN region;"),
        ),
    )
    .await
    .unwrap();
    eprintln!("not null without default: {fails:?}");
    if engine == Engine::Mysql {
        // MySQL fills existing rows with the type's implicit default ('').
        assert_eq!(fails, MigrationVerdict::RoundTrips);
    } else {
        assert!(
            matches!(fails, MigrationVerdict::UpFails { ref error } if error.to_lowercase().contains("null")),
            "{fails:?}"
        );
    }
}

#[tokio::test]
async fn slowdowns_are_measured_and_noise_is_not() {
    use attestmr_quality::perf::measure;
    if std::env::var("ATTESTMR_LANG_E2E").as_deref() != Ok("1") {
        eprintln!("skipping: set ATTESTMR_LANG_E2E=1");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let r = dir.path();
    let commit = |src: &str, branch: Option<&str>| {
        if let Some(b) = branch {
            git(r, &["checkout", "-q", "-B", b, "main"]);
        }
        std::fs::write(r.join("calc.py"), src).unwrap();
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
                "c",
            ],
        );
    };
    git(r, &["init", "-q", "-b", "main"]);
    commit(
        "def score(xs: list[int]) -> int:\n    return sum(xs)\n",
        None,
    );
    // Same work, different text: must not be called slower.
    commit(
        "def score(xs: list[int]) -> int:\n    total = sum(xs)\n    return total\n",
        Some("same"),
    );
    // Quadratic extra work.
    commit("def score(xs: list[int]) -> int:\n    t = 0\n    for _ in range(300):\n        t = sum(xs)\n    return t\n", Some("slow"));
    let config = SandboxConfig {
        runtime: ContainerRuntime::Auto,
        timeout_secs: 600,
        ..SandboxConfig::default()
    };
    let sandbox = ContainerSandbox::from_config(&config, Redactor::new())
        .await
        .unwrap();
    let same = measure(r, "main", "same", &sandbox, &config, &[])
        .await
        .unwrap();
    eprintln!("same: {same:?}");
    let slow = measure(r, "main", "slow", &sandbox, &config, &[])
        .await
        .unwrap();
    eprintln!("slow: {slow:?}");
    assert_eq!(same.len(), 1);
    assert!(!same[0].regression, "{same:?}");
    assert!(slow[0].regression && slow[0].change > 1.0, "{slow:?}");
}

const ORDERS_APP: &str = r#"import http.server, json
class H(http.server.BaseHTTPRequestHandler):
    def send(self, code, body):
        b = json.dumps(body).encode()
        self.send_response(code); self.send_header("Content-Type", "application/json"); self.send_header("Content-Length", str(len(b))); self.end_headers(); self.wfile.write(b)
    def do_GET(self):
        if self.headers.get("Authorization") != "Bearer test-token-41":
            return self.send(401, {"error": "unauthorized"})
        if self.path.startswith("/orders/"):
            return self.send(200, ORDER)
        self.send(404, {})
    def do_POST(self):
        data = json.loads(self.rfile.read(int(self.headers.get("content-length", 0))) or b"{}")
        if any(k not in data for k in REQUIRED):
            return self.send(422, {"error": "missing field"})
        self.send(201, {"id": 2})
    def log_message(self, *a): pass
http.server.ThreadingHTTPServer(("0.0.0.0", 8000), H).serve_forever()
"#;

const ORDERS_API: &str = r##"openapi: 3.0.0
paths:
  /orders/{id}:
    get:
      parameters:
        - {name: id, in: path, required: true, schema: {type: integer}}
      responses:
        "200":
          content:
            application/json:
              schema: {$ref: "#/components/schemas/Order"}
  /orders:
    post:
      requestBody:
        content:
          application/json:
            schema: {type: object, required: [item], properties: {item: {type: string}}}
      responses: {"201": {description: ok}}
components:
  schemas:
    Order: {type: object, properties: {id: {type: integer}, total: {type: number}}}
"##;

#[tokio::test]
async fn breaking_api_changes_are_shown_with_an_old_clients_call() {
    use attestmr_quality::api_proof::{old_calls, prove};
    if std::env::var("ATTESTMR_LANG_E2E").as_deref() != Ok("1") {
        eprintln!("skipping: set ATTESTMR_LANG_E2E=1");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let r = dir.path();
    let write = |order: &str, required: &str, api: &str| {
        std::fs::write(
            r.join("app.py"),
            format!("ORDER = {order}\nREQUIRED = {required}\n{ORDERS_APP}"),
        )
        .unwrap();
        std::fs::write(r.join("openapi.yaml"), api).unwrap();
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
                "c",
            ],
        );
    };
    git(r, &["init", "-q", "-b", "main"]);
    write("{'id': 1, 'total': 9.5}", "['item']", ORDERS_API);
    git(r, &["checkout", "-qb", "v2"]);
    write(
        "{'id': 1}",
        "['item', 'currency']",
        &ORDERS_API
            .replace("properties: {id: {type: integer}, total: {type: number}}", "properties: {id: {type: integer}}")
            .replace("required: [item], properties: {item: {type: string}}", "required: [item, currency], properties: {item: {type: string}, currency: {type: string}}"),
    );
    let files = attestmr_analysis::diff::file_versions(r, "main", "v2").unwrap();
    let breaks = attestmr_analysis::api_diff::breaks(&files);
    let calls = old_calls(&breaks, &files);
    assert_eq!(calls.len(), 2, "{breaks:?}");
    let project = ProjectConfig {
        languages: vec![Language::Python],
        serve_command: Some("python app.py".into()),
        serve_port: 8000,
        ..ProjectConfig::default()
    };
    let spec: attestmr_spec::Spec = serde_json::from_value(serde_json::json!({
        "schema_version": attestmr_spec::spec::SCHEMA_VERSION, "run_id": "r", "bilingual": false, "sources": [], "requirements": [],
        "contract": {"items": []}, "non_goals": [], "contradictions": [], "flags": [], "quarantined": [], "notes": []
    }))
    .unwrap();
    let config = SandboxConfig {
        runtime: ContainerRuntime::Auto,
        timeout_secs: 300,
        ..SandboxConfig::default()
    };
    let proxy = std::env::var("ATTESTMR_PROXY_IMAGE").unwrap_or_else(|_| "attestmr:dev".into());
    let sandbox = ContainerSandbox::from_config(&config, Redactor::new())
        .await
        .unwrap()
        .with_proxy(ProxySetup::from_image(proxy));
    // Without the token the GET fails on the old code too and shows nothing.
    let anonymous = prove(
        &calls,
        &spec,
        r,
        "main",
        "v2",
        &project,
        &Default::default(),
        &sandbox,
        &config,
    )
    .await
    .unwrap();
    assert!(
        anonymous
            .iter()
            .any(|p| !p.proven && p.note.contains("fails on the old code too")),
        "{anonymous:?}"
    );
    let auth = std::collections::BTreeMap::from([(
        "Authorization".to_owned(),
        "Bearer test-token-41".to_owned(),
    )]);
    let proofs = prove(
        &calls, &spec, r, "main", "v2", &project, &auth, &sandbox, &config,
    )
    .await
    .unwrap();
    for p in &proofs {
        eprintln!("{p:?}");
    }
    assert_eq!(proofs.len(), 2);
    assert!(proofs.iter().all(|p| p.proven), "{proofs:?}");
}

#[tokio::test]
async fn go_refactors_and_slowdowns_are_checked() {
    use attestmr_quality::equivalence::{check, Verdict};
    if std::env::var("ATTESTMR_LANG_E2E").as_deref() != Ok("1") {
        eprintln!("skipping: set ATTESTMR_LANG_E2E=1");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let r = dir.path();
    let commit = |body: &str, branch: Option<&str>| {
        if let Some(b) = branch {
            git(r, &["checkout", "-q", "-B", b, "main"]);
        }
        std::fs::create_dir_all(r.join("cart")).unwrap();
        std::fs::write(r.join("go.mod"), "module example.com/shop\n\ngo 1.22\n").unwrap();
        std::fs::write(
            r.join("cart/cart.go"),
            format!("package cart\n\nfunc total(xs []int, fee int) int {{\n{body}}}\n"),
        )
        .unwrap();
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
                "c",
            ],
        );
    };
    git(r, &["init", "-q", "-b", "main"]);
    commit(
        "\tt := fee\n\tfor _, x := range xs {\n\t\tt += x\n\t}\n\treturn t\n",
        None,
    );
    commit(
        "\tt := 0\n\tfor i := range xs {\n\t\tt += xs[i]\n\t}\n\treturn t + fee\n",
        Some("same"),
    );
    commit("\tt := 0\n\tfor _, x := range xs {\n\t\tt += x\n\t}\n\tif len(xs) == 0 {\n\t\treturn 0\n\t}\n\treturn t + fee\n", Some("changed"));
    commit("\tt := 0\n\tfor k := 0; k < 2000; k++ {\n\t\tt = fee\n\t\tfor _, x := range xs {\n\t\t\tt += x\n\t\t}\n\t}\n\treturn t\n", Some("slow"));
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
    let project = ProjectConfig {
        languages: vec![Language::Go],
        ..ProjectConfig::default()
    };
    let same = check(r, "main", "same", &project, &sandbox, &config, 60)
        .await
        .unwrap();
    eprintln!("same: {same:?}");
    assert!(matches!(same[0].verdict, Verdict::Same { .. }), "{same:?}");
    let changed = check(r, "main", "changed", &project, &sandbox, &config, 60)
        .await
        .unwrap();
    eprintln!("changed: {changed:?}");
    assert!(
        matches!(changed[0].verdict, Verdict::Changed { .. }),
        "{changed:?}"
    );
    let slow = attestmr_quality::perf::measure(r, "main", "slow", &sandbox, &config, &[])
        .await
        .unwrap();
    let quick = attestmr_quality::perf::measure(r, "main", "same", &sandbox, &config, &[])
        .await
        .unwrap();
    eprintln!("slow: {slow:?}\nquick: {quick:?}");
    assert!(slow[0].regression, "{slow:?}");
    assert!(!quick[0].regression, "{quick:?}");
}

#[tokio::test]
async fn typescript_slowdowns_are_measured() {
    if std::env::var("ATTESTMR_LANG_E2E").as_deref() != Ok("1") {
        eprintln!("skipping: set ATTESTMR_LANG_E2E=1");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let r = dir.path();
    let commit = |body: &str, branch: Option<&str>| {
        if let Some(b) = branch {
            git(r, &["checkout", "-q", "-B", b, "main"]);
        }
        std::fs::write(
            r.join("score.ts"),
            format!("export function score(xs: number[]): number {{\n{body}}}\n"),
        )
        .unwrap();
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
                "c",
            ],
        );
    };
    git(r, &["init", "-q", "-b", "main"]);
    commit("  return xs.reduce((a, b) => a + b, 0);\n", None);
    commit(
        "  let t = 0;\n  for (const x of xs) t += x;\n  return t;\n",
        Some("same"),
    );
    commit("  let t = 0;\n  for (let k = 0; k < 500; k++) { t = 0; for (const x of xs) t += x; }\n  return t;\n", Some("slow"));
    let config = SandboxConfig {
        runtime: ContainerRuntime::Auto,
        timeout_secs: 600,
        ..SandboxConfig::default()
    };
    let sandbox = ContainerSandbox::from_config(&config, Redactor::new())
        .await
        .unwrap();
    let slow = attestmr_quality::perf::measure(r, "main", "slow", &sandbox, &config, &[])
        .await
        .unwrap();
    let same = attestmr_quality::perf::measure(r, "main", "same", &sandbox, &config, &[])
        .await
        .unwrap();
    eprintln!("slow: {slow:?}\nsame: {same:?}");
    assert!(slow[0].regression, "{slow:?}");
    assert!(!same[0].regression, "{same:?}");
}

#[tokio::test]
async fn go_methods_on_structs_are_compared() {
    use attestmr_quality::equivalence::{check, Verdict};
    if std::env::var("ATTESTMR_LANG_E2E").as_deref() != Ok("1") {
        eprintln!("skipping: set ATTESTMR_LANG_E2E=1");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let r = dir.path();
    const TYPES: &str = "package cart\n\ntype Cents int\n\ntype Item struct {\n\tName  string `json:\"name\"`\n\tPrice Cents  `json:\"price\"`\n\tQty   int    `json:\"qty\"`\n}\n\ntype Cart struct {\n\tItems []Item `json:\"items\"`\n\tSeen  int\n}\n";
    let commit = |body: &str, branch: Option<&str>| {
        if let Some(b) = branch {
            git(r, &["checkout", "-q", "-B", b, "main"]);
        }
        std::fs::create_dir_all(r.join("cart")).unwrap();
        std::fs::write(r.join("go.mod"), "module example.com/shop\n\ngo 1.22\n").unwrap();
        std::fs::write(r.join("cart/types.go"), TYPES).unwrap();
        std::fs::write(
            r.join("cart/cart.go"),
            format!("package cart\n\nfunc (c *Cart) Total(fee *int) Cents {{\n{body}}}\n"),
        )
        .unwrap();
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
                "c",
            ],
        );
    };
    git(r, &["init", "-q", "-b", "main"]);
    commit("\tc.Seen++\n\tvar t Cents\n\tfor _, it := range c.Items {\n\t\tt += it.Price * Cents(it.Qty)\n\t}\n\tif fee != nil {\n\t\tt += Cents(*fee)\n\t}\n\treturn t\n", None);
    commit("\tc.Seen += 1\n\tt := Cents(0)\n\tfor i := range c.Items {\n\t\tt += Cents(c.Items[i].Qty) * c.Items[i].Price\n\t}\n\tif fee == nil {\n\t\treturn t\n\t}\n\treturn t + Cents(*fee)\n", Some("same"));
    // Forgets to count the call: the result is the same, the receiver is not.
    commit("\tvar t Cents\n\tfor _, it := range c.Items {\n\t\tt += it.Price * Cents(it.Qty)\n\t}\n\tif fee != nil {\n\t\tt += Cents(*fee)\n\t}\n\treturn t\n", Some("changed"));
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
    let project = ProjectConfig {
        languages: vec![Language::Go],
        ..ProjectConfig::default()
    };
    let same = check(r, "main", "same", &project, &sandbox, &config, 60)
        .await
        .unwrap();
    eprintln!("same: {same:?}");
    assert_eq!(same.len(), 1);
    assert_eq!(same[0].function, "Cart.Total");
    assert!(matches!(same[0].verdict, Verdict::Same { .. }), "{same:?}");
    let changed = check(r, "main", "changed", &project, &sandbox, &config, 60)
        .await
        .unwrap();
    eprintln!("changed: {changed:?}");
    assert!(
        matches!(changed[0].verdict, Verdict::Changed { .. }),
        "{changed:?}"
    );
}

#[tokio::test]
async fn php_refactors_and_slowdowns_are_checked() {
    use attestmr_quality::equivalence::{check, Verdict};
    if std::env::var("ATTESTMR_LANG_E2E").as_deref() != Ok("1") {
        eprintln!("skipping: set ATTESTMR_LANG_E2E=1");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let r = dir.path();
    let commit = |body: &str, branch: Option<&str>| {
        if let Some(b) = branch {
            git(r, &["checkout", "-q", "-B", b, "main"]);
        }
        std::fs::create_dir_all(r.join("src")).unwrap();
        std::fs::write(
            r.join("src/Cart.php"),
            format!("<?php\ndeclare(strict_types=1);\n\nnamespace App;\n\nfinal class Cart\n{{\n    /** @param int[] $items */\n    public static function total(array $items, ?int $fee): int\n    {{\n{body}    }}\n}}\n"),
        )
        .unwrap();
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
                "c",
            ],
        );
    };
    git(r, &["init", "-q", "-b", "main"]);
    commit("        return array_sum($items) + ($fee ?? 0);\n", None);
    commit("        $t = $fee ?? 0;\n        foreach ($items as $i) { $t += $i; }\n        return $t;\n", Some("same"));
    commit("        if ($items === []) { return 0; }\n        return array_sum($items) + ($fee ?? 0);\n", Some("changed"));
    commit("        $t = 0;\n        for ($k = 0; $k < 300; $k++) { $t = array_sum($items); }\n        return $t + ($fee ?? 0);\n", Some("slow"));
    let config = SandboxConfig {
        runtime: ContainerRuntime::Auto,
        timeout_secs: 600,
        ..SandboxConfig::default()
    };
    let sandbox = ContainerSandbox::from_config(&config, Redactor::new())
        .await
        .unwrap();
    let project = ProjectConfig {
        languages: vec![Language::Php],
        ..ProjectConfig::default()
    };
    let same = check(r, "main", "same", &project, &sandbox, &config, 60)
        .await
        .unwrap();
    eprintln!("same: {same:?}");
    assert_eq!(same[0].function, "Cart::total");
    assert!(matches!(same[0].verdict, Verdict::Same { .. }), "{same:?}");
    let changed = check(r, "main", "changed", &project, &sandbox, &config, 60)
        .await
        .unwrap();
    eprintln!("changed: {changed:?}");
    assert!(
        matches!(changed[0].verdict, Verdict::Changed { .. }),
        "{changed:?}"
    );
    let slow = attestmr_quality::perf::measure(r, "main", "slow", &sandbox, &config, &[])
        .await
        .unwrap();
    eprintln!("slow: {slow:?}");
    assert!(slow[0].regression, "{slow:?}");
}

#[tokio::test]
async fn java_refactors_and_slowdowns_are_checked() {
    use attestmr_quality::equivalence::{check, Verdict};
    if std::env::var("ATTESTMR_LANG_E2E").as_deref() != Ok("1") {
        eprintln!("skipping: set ATTESTMR_LANG_E2E=1");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let r = dir.path();
    const POM: &str = r#"<project xmlns="http://maven.apache.org/POM/4.0.0"><modelVersion>4.0.0</modelVersion><groupId>com.acme</groupId><artifactId>cart</artifactId><version>1</version>
<properties><maven.compiler.release>21</maven.compiler.release><project.build.sourceEncoding>UTF-8</project.build.sourceEncoding></properties></project>"#;
    let commit = |body: &str, branch: Option<&str>| {
        if let Some(b) = branch {
            git(r, &["checkout", "-q", "-B", b, "main"]);
        }
        std::fs::create_dir_all(r.join("src/main/java/com/acme")).unwrap();
        std::fs::write(r.join("pom.xml"), POM).unwrap();
        std::fs::write(
            r.join("src/main/java/com/acme/Pricing.java"),
            format!("package com.acme;\n\nimport java.util.List;\n\npublic final class Pricing {{\n    static long total(List<Integer> items, int fee) {{\n{body}    }}\n}}\n"),
        )
        .unwrap();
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
                "c",
            ],
        );
    };
    git(r, &["init", "-q", "-b", "main"]);
    commit("        long t = fee;\n        for (int i : items) {\n            t += i;\n        }\n        return t;\n", None);
    commit(
        "        return fee + items.stream().mapToLong(Integer::longValue).sum();\n",
        Some("same"),
    );
    commit("        if (items.isEmpty()) {\n            return 0;\n        }\n        return fee + items.stream().mapToLong(Integer::longValue).sum();\n", Some("changed"));
    commit("        long t = 0;\n        for (int k = 0; k < 2000; k++) {\n            t = fee;\n            for (int i : items) {\n                t += i * (k % 2 == 0 ? 1 : 1);\n            }\n        }\n        return t;\n", Some("slow"));
    let config = SandboxConfig {
        runtime: ContainerRuntime::Auto,
        timeout_secs: 900,
        ..SandboxConfig::default()
    };
    let proxy = std::env::var("ATTESTMR_PROXY_IMAGE").unwrap_or_else(|_| "attestmr:dev".into());
    let sandbox = ContainerSandbox::from_config(&config, Redactor::new())
        .await
        .unwrap()
        .with_proxy(ProxySetup::from_image(proxy));
    let project = ProjectConfig {
        languages: vec![Language::Java],
        ..ProjectConfig::default()
    };
    let same = check(r, "main", "same", &project, &sandbox, &config, 60)
        .await
        .unwrap();
    eprintln!("same: {same:?}");
    assert_eq!(same[0].function, "Pricing.total");
    assert!(matches!(same[0].verdict, Verdict::Same { .. }), "{same:?}");
    let changed = check(r, "main", "changed", &project, &sandbox, &config, 60)
        .await
        .unwrap();
    eprintln!("changed: {changed:?}");
    assert!(
        matches!(changed[0].verdict, Verdict::Changed { .. }),
        "{changed:?}"
    );
    let slow = attestmr_quality::perf::measure(r, "main", "slow", &sandbox, &config, &[])
        .await
        .unwrap();
    eprintln!("slow: {slow:?}");
    assert!(slow[0].regression, "{slow:?}");
}

#[tokio::test]
async fn rust_refactors_and_slowdowns_are_checked() {
    use attestmr_quality::equivalence::{check, Verdict};
    if std::env::var("ATTESTMR_LANG_E2E").as_deref() != Ok("1") {
        eprintln!("skipping: set ATTESTMR_LANG_E2E=1");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let r = dir.path();
    let commit = |body: &str, branch: Option<&str>| {
        if let Some(b) = branch {
            git(r, &["checkout", "-q", "-B", b, "main"]);
        }
        std::fs::create_dir_all(r.join("src")).unwrap();
        std::fs::write(
            r.join("Cargo.toml"),
            "[package]\nname = \"shop-core\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
        )
        .unwrap();
        std::fs::write(r.join("src/lib.rs"), "pub mod cart;\n").unwrap();
        std::fs::write(
            r.join("src/cart.rs"),
            format!("pub fn total(items: &[i64], fee: Option<i64>) -> i64 {{\n{body}}}\n"),
        )
        .unwrap();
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
                "c",
            ],
        );
    };
    git(r, &["init", "-q", "-b", "main"]);
    commit("    items.iter().sum::<i64>() + fee.unwrap_or(0)\n", None);
    commit(
        "    let mut t = fee.unwrap_or(0);\n    for i in items {\n        t += i;\n    }\n    t\n",
        Some("same"),
    );
    commit("    if items.is_empty() {\n        return 0;\n    }\n    items.iter().sum::<i64>() + fee.unwrap_or(0)\n", Some("changed"));
    commit("    let mut t = 0;\n    for k in 0..3000 {\n        t = std::hint::black_box(items.iter().sum::<i64>() + k - k);\n    }\n    t + fee.unwrap_or(0)\n", Some("slow"));
    let config = SandboxConfig {
        runtime: ContainerRuntime::Auto,
        timeout_secs: 900,
        ..SandboxConfig::default()
    };
    let proxy = std::env::var("ATTESTMR_PROXY_IMAGE").unwrap_or_else(|_| "attestmr:dev".into());
    let sandbox = ContainerSandbox::from_config(&config, Redactor::new())
        .await
        .unwrap()
        .with_proxy(ProxySetup::from_image(proxy));
    let project = ProjectConfig {
        languages: vec![Language::Rust],
        ..ProjectConfig::default()
    };
    let same = check(r, "main", "same", &project, &sandbox, &config, 60)
        .await
        .unwrap();
    eprintln!("same: {same:?}");
    assert!(matches!(same[0].verdict, Verdict::Same { .. }), "{same:?}");
    let changed = check(r, "main", "changed", &project, &sandbox, &config, 60)
        .await
        .unwrap();
    eprintln!("changed: {changed:?}");
    assert!(
        matches!(changed[0].verdict, Verdict::Changed { .. }),
        "{changed:?}"
    );
    let slow = attestmr_quality::perf::measure(r, "main", "slow", &sandbox, &config, &[])
        .await
        .unwrap();
    eprintln!("slow: {slow:?}");
    assert!(slow[0].regression, "{slow:?}");
}

#[tokio::test]
async fn kotlin_refactors_are_checked() {
    use attestmr_quality::equivalence::{check, Verdict};
    if std::env::var("ATTESTMR_LANG_E2E").as_deref() != Ok("1") {
        eprintln!("skipping: set ATTESTMR_LANG_E2E=1");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let r = dir.path();
    let commit = |body: &str, branch: Option<&str>| {
        if let Some(b) = branch {
            git(r, &["checkout", "-q", "-B", b, "main"]);
        }
        std::fs::create_dir_all(r.join("src/main/kotlin/com/acme")).unwrap();
        std::fs::write(
            r.join("settings.gradle.kts"),
            "rootProject.name = \"cart\"\n",
        )
        .unwrap();
        std::fs::write(r.join("build.gradle.kts"), "plugins { kotlin(\"jvm\") version \"2.0.21\" }\nrepositories { mavenCentral() }\nkotlin { jvmToolchain(21) }\n").unwrap();
        std::fs::write(
            r.join("src/main/kotlin/com/acme/pricing.kt"),
            format!(
                "package com.acme\n\nfun total(items: List<Int>, fee: Int?): Long {{\n{body}}}\n"
            ),
        )
        .unwrap();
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
                "c",
            ],
        );
    };
    git(r, &["init", "-q", "-b", "main"]);
    commit("    return items.sum().toLong() + (fee ?: 0)\n", None);
    commit(
        "    var t = (fee ?: 0).toLong()\n    for (i in items) t += i\n    return t\n",
        Some("same"),
    );
    commit(
        "    if (items.isEmpty()) return 0\n    return items.sum().toLong() + (fee ?: 0)\n",
        Some("changed"),
    );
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
    let project = ProjectConfig {
        languages: vec![Language::Kotlin],
        ..ProjectConfig::default()
    };
    let same = check(r, "main", "same", &project, &sandbox, &config, 60)
        .await
        .unwrap();
    eprintln!("same: {same:?}");
    assert_eq!(same[0].function, "PricingKt.total");
    assert!(matches!(same[0].verdict, Verdict::Same { .. }), "{same:?}");
    let changed = check(r, "main", "changed", &project, &sandbox, &config, 60)
        .await
        .unwrap();
    eprintln!("changed: {changed:?}");
    assert!(
        matches!(changed[0].verdict, Verdict::Changed { .. }),
        "{changed:?}"
    );
}

#[tokio::test]
async fn csharp_refactors_and_slowdowns_are_checked() {
    use attestmr_quality::equivalence::{check, Verdict};
    if std::env::var("ATTESTMR_LANG_E2E").as_deref() != Ok("1") {
        eprintln!("skipping: set ATTESTMR_LANG_E2E=1");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let r = dir.path();
    let commit = |body: &str, branch: Option<&str>| {
        if let Some(b) = branch {
            git(r, &["checkout", "-q", "-B", b, "main"]);
        }
        std::fs::create_dir_all(r.join("Shop")).unwrap();
        std::fs::write(r.join("Shop/Shop.csproj"), "<Project Sdk=\"Microsoft.NET.Sdk\">\n  <PropertyGroup>\n    <TargetFramework>net9.0</TargetFramework>\n    <ImplicitUsings>enable</ImplicitUsings>\n  </PropertyGroup>\n</Project>\n").unwrap();
        std::fs::write(
            r.join("Shop/Pricing.cs"),
            format!("namespace Shop;\n\npublic static class Pricing\n{{\n    public static long Total(List<int> items, int? fee)\n    {{\n{body}    }}\n}}\n"),
        )
        .unwrap();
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
                "c",
            ],
        );
    };
    git(r, &["init", "-q", "-b", "main"]);
    commit(
        "        return items.Sum(i => (long)i) + (fee ?? 0);\n",
        None,
    );
    commit(
        "        long t = fee ?? 0;\n        foreach (var i in items) t += i;\n        return t;\n",
        Some("same"),
    );
    commit("        if (items.Count == 0) return 0;\n        return items.Sum(i => (long)i) + (fee ?? 0);\n", Some("changed"));
    commit("        long t = 0;\n        for (var k = 0; k < 2000; k++) t = items.Sum(i => (long)i);\n        return t + (fee ?? 0);\n", Some("slow"));
    let config = SandboxConfig {
        runtime: ContainerRuntime::Auto,
        timeout_secs: 900,
        ..SandboxConfig::default()
    };
    let proxy = std::env::var("ATTESTMR_PROXY_IMAGE").unwrap_or_else(|_| "attestmr:dev".into());
    let sandbox = ContainerSandbox::from_config(&config, Redactor::new())
        .await
        .unwrap()
        .with_proxy(ProxySetup::from_image(proxy));
    let project = ProjectConfig {
        languages: vec![Language::Csharp],
        ..ProjectConfig::default()
    };
    let same = check(r, "main", "same", &project, &sandbox, &config, 60)
        .await
        .unwrap();
    eprintln!("same: {same:?}");
    assert_eq!(same[0].function, "Pricing.Total");
    assert!(matches!(same[0].verdict, Verdict::Same { .. }), "{same:?}");
    let changed = check(r, "main", "changed", &project, &sandbox, &config, 60)
        .await
        .unwrap();
    eprintln!("changed: {changed:?}");
    assert!(
        matches!(changed[0].verdict, Verdict::Changed { .. }),
        "{changed:?}"
    );
    let slow = attestmr_quality::perf::measure(r, "main", "slow", &sandbox, &config, &[])
        .await
        .unwrap();
    eprintln!("slow: {slow:?}");
    assert!(slow[0].regression, "{slow:?}");
}

#[tokio::test]
async fn dart_refactors_and_slowdowns_are_checked() {
    use attestmr_quality::equivalence::{check, Verdict};
    if std::env::var("ATTESTMR_LANG_E2E").as_deref() != Ok("1") {
        eprintln!("skipping: set ATTESTMR_LANG_E2E=1");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let r = dir.path();
    let commit = |body: &str, branch: Option<&str>| {
        if let Some(b) = branch {
            git(r, &["checkout", "-q", "-B", b, "main"]);
        }
        std::fs::create_dir_all(r.join("lib")).unwrap();
        std::fs::write(
            r.join("pubspec.yaml"),
            "name: shop\nenvironment:\n  sdk: ^3.0.0\n",
        )
        .unwrap();
        std::fs::write(
            r.join("lib/cart.dart"),
            format!("int total(List<int> items, int? fee) {{\n{body}}}\n"),
        )
        .unwrap();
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
                "c",
            ],
        );
    };
    git(r, &["init", "-q", "-b", "main"]);
    commit(
        "  return items.fold(0, (a, b) => a + b) + (fee ?? 0);\n",
        None,
    );
    commit(
        "  var t = fee ?? 0;\n  for (final i in items) {\n    t += i;\n  }\n  return t;\n",
        Some("same"),
    );
    commit(
        "  if (items.isEmpty) return 0;\n  return items.fold(0, (a, b) => a + b) + (fee ?? 0);\n",
        Some("changed"),
    );
    commit("  var t = 0;\n  for (var k = 0; k < 2000; k++) {\n    t = items.fold(0, (a, b) => a + b);\n  }\n  return t + (fee ?? 0);\n", Some("slow"));
    let config = SandboxConfig {
        runtime: ContainerRuntime::Auto,
        timeout_secs: 900,
        ..SandboxConfig::default()
    };
    let proxy = std::env::var("ATTESTMR_PROXY_IMAGE").unwrap_or_else(|_| "attestmr:dev".into());
    let sandbox = ContainerSandbox::from_config(&config, Redactor::new())
        .await
        .unwrap()
        .with_proxy(ProxySetup::from_image(proxy));
    let project = ProjectConfig {
        languages: vec![Language::Dart],
        ..ProjectConfig::default()
    };
    let same = check(r, "main", "same", &project, &sandbox, &config, 60)
        .await
        .unwrap();
    eprintln!("same: {same:?}");
    assert!(matches!(same[0].verdict, Verdict::Same { .. }), "{same:?}");
    let changed = check(r, "main", "changed", &project, &sandbox, &config, 60)
        .await
        .unwrap();
    eprintln!("changed: {changed:?}");
    assert!(
        matches!(changed[0].verdict, Verdict::Changed { .. }),
        "{changed:?}"
    );
    let slow = attestmr_quality::perf::measure(r, "main", "slow", &sandbox, &config, &[])
        .await
        .unwrap();
    eprintln!("slow: {slow:?}");
    assert!(slow[0].regression, "{slow:?}");
}

#[tokio::test]
async fn ruby_refactors_and_slowdowns_are_checked() {
    use attestmr_quality::equivalence::{check, Verdict};
    if std::env::var("ATTESTMR_LANG_E2E").as_deref() != Ok("1") {
        eprintln!("skipping: set ATTESTMR_LANG_E2E=1");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let r = dir.path();
    let commit = |body: &str, branch: Option<&str>| {
        if let Some(b) = branch {
            git(r, &["checkout", "-q", "-B", b, "main"]);
        }
        std::fs::create_dir_all(r.join("lib/shop")).unwrap();
        std::fs::write(
            r.join("lib/shop/pricing.rb"),
            format!("module Shop\n  module Pricing\n    # @param items [Array<Integer>]\n    # @param fee [Integer, nil]\n    def self.total(items, fee)\n{body}    end\n  end\nend\n"),
        )
        .unwrap();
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
                "c",
            ],
        );
    };
    git(r, &["init", "-q", "-b", "main"]);
    commit("      items.sum + (fee || 0)\n", None);
    commit(
        "      t = fee || 0\n      items.each { |i| t += i }\n      t\n",
        Some("same"),
    );
    commit(
        "      return 0 if items.empty?\n      items.sum + (fee || 0)\n",
        Some("changed"),
    );
    commit(
        "      t = 0\n      300.times { t = items.sum }\n      t + (fee || 0)\n",
        Some("slow"),
    );
    let config = SandboxConfig {
        runtime: ContainerRuntime::Auto,
        timeout_secs: 600,
        ..SandboxConfig::default()
    };
    let sandbox = ContainerSandbox::from_config(&config, Redactor::new())
        .await
        .unwrap();
    let project = ProjectConfig {
        languages: vec![Language::Ruby],
        ..ProjectConfig::default()
    };
    let same = check(r, "main", "same", &project, &sandbox, &config, 60)
        .await
        .unwrap();
    eprintln!("same: {same:?}");
    assert_eq!(same[0].function, "Shop::Pricing.total");
    assert!(matches!(same[0].verdict, Verdict::Same { .. }), "{same:?}");
    let changed = check(r, "main", "changed", &project, &sandbox, &config, 60)
        .await
        .unwrap();
    eprintln!("changed: {changed:?}");
    assert!(
        matches!(changed[0].verdict, Verdict::Changed { .. }),
        "{changed:?}"
    );
    let slow = attestmr_quality::perf::measure(r, "main", "slow", &sandbox, &config, &[])
        .await
        .unwrap();
    eprintln!("slow: {slow:?}");
    assert!(slow[0].regression, "{slow:?}");
}

#[tokio::test]
async fn swift_refactors_and_slowdowns_are_checked() {
    use attestmr_quality::equivalence::{check, Verdict};
    if std::env::var("ATTESTMR_LANG_E2E").as_deref() != Ok("1") {
        eprintln!("skipping: set ATTESTMR_LANG_E2E=1");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let r = dir.path();
    let commit = |body: &str, branch: Option<&str>| {
        if let Some(b) = branch {
            git(r, &["checkout", "-q", "-B", b, "main"]);
        }
        std::fs::create_dir_all(r.join("Sources/Shop")).unwrap();
        std::fs::write(
            r.join("Package.swift"),
            "// swift-tools-version:5.9\nimport PackageDescription\nlet package = Package(\n    name: \"Shop\",\n    products: [.library(name: \"Shop\", targets: [\"Shop\"])],\n    targets: [.target(name: \"Shop\")]\n)\n",
        )
        .unwrap();
        std::fs::write(
            r.join("Sources/Shop/Pricing.swift"),
            format!("public func total(_ items: [Int], fee: Int?) -> Int {{\n{body}}}\n"),
        )
        .unwrap();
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
                "c",
            ],
        );
    };
    git(r, &["init", "-q", "-b", "main"]);
    commit("    items.reduce(0, +) + (fee ?? 0)\n", None);
    commit(
        "    var t = fee ?? 0\n    for i in items { t += i }\n    return t\n",
        Some("same"),
    );
    commit(
        "    if items.isEmpty { return 0 }\n    return items.reduce(0, +) + (fee ?? 0)\n",
        Some("changed"),
    );
    commit("    var t = 0\n    for k in 0..<3000 { t = items.reduce(0, +) &+ k &- k }\n    return t + (fee ?? 0)\n", Some("slow"));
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
    let project = ProjectConfig {
        languages: vec![Language::Swift],
        ..ProjectConfig::default()
    };
    let same = check(r, "main", "same", &project, &sandbox, &config, 60)
        .await
        .unwrap();
    eprintln!("same: {same:?}");
    assert!(matches!(same[0].verdict, Verdict::Same { .. }), "{same:?}");
    let changed = check(r, "main", "changed", &project, &sandbox, &config, 60)
        .await
        .unwrap();
    eprintln!("changed: {changed:?}");
    assert!(
        matches!(changed[0].verdict, Verdict::Changed { .. }),
        "{changed:?}"
    );
    let slow = attestmr_quality::perf::measure(r, "main", "slow", &sandbox, &config, &[])
        .await
        .unwrap();
    eprintln!("slow: {slow:?}");
    assert!(slow[0].regression, "{slow:?}");
}

#[tokio::test]
async fn java_in_a_monorepo_component_is_compared_from_its_folder() {
    use attestmr_core::config::ComponentConfig;
    use attestmr_quality::equivalence::{check, Verdict};
    if std::env::var("ATTESTMR_LANG_E2E").as_deref() != Ok("1") {
        eprintln!("skipping: set ATTESTMR_LANG_E2E=1");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let r = dir.path();
    const POM: &str = r#"<project xmlns="http://maven.apache.org/POM/4.0.0"><modelVersion>4.0.0</modelVersion><groupId>com.acme</groupId><artifactId>billing</artifactId><version>1</version>
<properties><maven.compiler.release>21</maven.compiler.release><project.build.sourceEncoding>UTF-8</project.build.sourceEncoding></properties></project>"#;
    let commit = |body: &str, branch: Option<&str>| {
        if let Some(b) = branch {
            git(r, &["checkout", "-q", "-B", b, "main"]);
        }
        std::fs::create_dir_all(r.join("services/billing/src/main/java/com/acme")).unwrap();
        std::fs::create_dir_all(r.join("tools")).unwrap();
        std::fs::write(r.join("tools/report.py"), "print('report')\n").unwrap();
        std::fs::write(r.join("services/billing/pom.xml"), POM).unwrap();
        std::fs::write(
            r.join("services/billing/src/main/java/com/acme/Fees.java"),
            format!("package com.acme;\n\npublic final class Fees {{\n    static long fee(long amount) {{\n{body}    }}\n}}\n"),
        )
        .unwrap();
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
                "c",
            ],
        );
    };
    git(r, &["init", "-q", "-b", "main"]);
    commit("        return amount > 100 ? amount / 10 : 5;\n", None);
    commit("        if (amount <= 100) {\n            return 5;\n        }\n        return amount / 10;\n", Some("same"));
    commit(
        "        return amount >= 100 ? amount / 10 : 5;\n",
        Some("changed"),
    );
    let project = ProjectConfig {
        languages: vec![Language::Python],
        components: vec![ComponentConfig {
            name: "billing".into(),
            path: "services/billing".into(),
            languages: vec![Language::Java],
            install_commands: vec![],
            build_commands: vec![],
            test_commands: vec![],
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
        timeout_secs: 900,
        ..SandboxConfig::default()
    };
    let proxy = std::env::var("ATTESTMR_PROXY_IMAGE").unwrap_or_else(|_| "attestmr:dev".into());
    let sandbox = ContainerSandbox::from_config(&config, Redactor::new())
        .await
        .unwrap()
        .with_proxy(ProxySetup::from_image(proxy));
    let same = check(r, "main", "same", &project, &sandbox, &config, 60)
        .await
        .unwrap();
    eprintln!("monorepo same: {same:?}");
    assert_eq!(
        same[0].file,
        "services/billing/src/main/java/com/acme/Fees.java"
    );
    assert!(matches!(same[0].verdict, Verdict::Same { .. }), "{same:?}");
    let changed = check(r, "main", "changed", &project, &sandbox, &config, 60)
        .await
        .unwrap();
    eprintln!("monorepo changed: {changed:?}");
    assert!(
        matches!(changed[0].verdict, Verdict::Changed { .. }),
        "{changed:?}"
    );
}

#[tokio::test]
async fn narrowed_test_commands_run_only_the_related_tests() {
    use attestmr_quality::related_tests::narrow;
    if std::env::var("ATTESTMR_LANG_E2E").as_deref() != Ok("1") {
        eprintln!("skipping: set ATTESTMR_LANG_E2E=1");
        return;
    }
    let is_test = |p: &str| p.contains("/test/") || p.ends_with("_test.go");
    let config = SandboxConfig {
        runtime: ContainerRuntime::Auto,
        timeout_secs: 900,
        ..SandboxConfig::default()
    };
    let proxy = std::env::var("ATTESTMR_PROXY_IMAGE").unwrap_or_else(|_| "attestmr:dev".into());
    let sandbox = ContainerSandbox::from_config(&config, Redactor::new())
        .await
        .unwrap()
        .with_proxy(ProxySetup::from_image(proxy));
    let run = |dir: &Path, lang: Language, cmd: String, net: attestmr_sandbox::Network| {
        attestmr_sandbox::SandboxSpec {
            image: config.images[&lang].clone(),
            command: vec!["sh".into(), "-c".into(), cmd],
            workdir: dir.to_path_buf(),
            env: attestmr_core::languages::sandbox_env(&[lang]),
            network: net,
            limits: attestmr_sandbox::Limits::from_config(&config),
            output_limit: 256 * 1024,
            mounts: vec![],
            docker: None,
        }
    };

    // Maven: two test classes, one names the changed class.
    let m = tempfile::tempdir().unwrap();
    let w = |root: &Path, p: &str, t: &str| {
        let path = root.join(p);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, t).unwrap();
    };
    w(
        m.path(),
        "pom.xml",
        r#"<project xmlns="http://maven.apache.org/POM/4.0.0"><modelVersion>4.0.0</modelVersion><groupId>a</groupId><artifactId>a</artifactId><version>1</version>
<properties><maven.compiler.release>21</maven.compiler.release><project.build.sourceEncoding>UTF-8</project.build.sourceEncoding></properties>
<dependencies><dependency><groupId>org.junit.jupiter</groupId><artifactId>junit-jupiter</artifactId><version>5.11.3</version><scope>test</scope></dependency></dependencies>
<build><plugins><plugin><artifactId>maven-surefire-plugin</artifactId><version>3.5.2</version></plugin></plugins></build></project>"#,
    );
    w(
        m.path(),
        "src/main/java/a/Pricing.java",
        "package a; public class Pricing { public int f() { return 1; } }",
    );
    w(
        m.path(),
        "src/main/java/a/Other.java",
        "package a; public class Other { public int g() { return 2; } }",
    );
    w(m.path(), "src/test/java/a/PricingTest.java", "package a; import org.junit.jupiter.api.Test; class PricingTest { @Test void t() { new Pricing().f(); } }");
    w(m.path(), "src/test/java/a/OtherTest.java", "package a; import org.junit.jupiter.api.Test; class OtherTest { @Test void t() { new Other().g(); } }");
    let install = attestmr_analysis::project::detect(m.path())
        .install_commands
        .join(" && ");
    let prep = attestmr_sandbox::Sandbox::run(
        &sandbox,
        &run(
            m.path(),
            Language::Java,
            install,
            attestmr_sandbox::Network::Registries(config.registries.clone()),
        ),
    )
    .await
    .unwrap();
    assert!(prep.success(), "{}", prep.stderr);
    let cmd = narrow(
        "mvn -B -o test",
        m.path(),
        &["src/main/java/a/Pricing.java".into()],
        &is_test,
    )
    .unwrap();
    let out = attestmr_sandbox::Sandbox::run(
        &sandbox,
        &run(
            m.path(),
            Language::Java,
            cmd.clone(),
            attestmr_sandbox::Network::Off,
        ),
    )
    .await
    .unwrap();
    eprintln!("maven: {cmd}");
    assert!(out.success(), "{}", out.stdout);
    assert!(
        out.stdout.contains("Tests run: 1, Failures: 0")
            && out.stdout.contains("a.PricingTest")
            && !out.stdout.contains("a.OtherTest"),
        "{}",
        out.stdout
    );

    // Go: only the changed package's tests run.
    let g = tempfile::tempdir().unwrap();
    w(g.path(), "go.mod", "module example.com/shop\n\ngo 1.22\n");
    w(
        g.path(),
        "orders/orders.go",
        "package orders\n\nfunc One() int { return 1 }\n",
    );
    w(
        g.path(),
        "orders/orders_test.go",
        "package orders\n\nimport \"testing\"\n\nfunc TestOne(t *testing.T) {}\n",
    );
    w(
        g.path(),
        "billing/billing.go",
        "package billing\n\nfunc Two() int { return 2 }\n",
    );
    w(g.path(), "billing/billing_test.go", "package billing\n\nimport \"testing\"\n\nfunc TestTwo(t *testing.T) { t.Fatal(\"must not run\") }\n");
    let cmd = narrow(
        "go test ./...",
        g.path(),
        &["orders/orders.go".into()],
        &is_test,
    )
    .unwrap();
    let out = attestmr_sandbox::Sandbox::run(
        &sandbox,
        &run(
            g.path(),
            Language::Go,
            cmd.clone(),
            attestmr_sandbox::Network::Off,
        ),
    )
    .await
    .unwrap();
    eprintln!("go: {cmd}");
    assert!(out.success(), "{}{}", out.stdout, out.stderr);
}
