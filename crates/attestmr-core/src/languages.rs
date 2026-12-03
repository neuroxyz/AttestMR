//! What AttestMR knows about each language: files, test conventions, the
//! sandbox image and the package registries its builds need. Detection,
//! the test-cheating detector, package checks and the sandbox all read
//! this one table, so adding a language starts here.

use crate::config::Language;

#[derive(Debug, Clone, Copy)]
pub struct LanguageProfile {
    pub language: Language,
    pub name: &'static str,
    /// Source file extensions, without the dot.
    pub extensions: &'static [&'static str],
    /// Default sandbox image; override per language in `[sandbox.images]`.
    pub image: &'static str,
    /// Package registry hosts reachable during dependency installation.
    pub registries: &'static [&'static str],
    /// Directory names that hold tests.
    pub test_dirs: &'static [&'static str],
    /// File-name suffixes and prefixes of test files.
    pub test_suffixes: &'static [&'static str],
    pub test_prefixes: &'static [&'static str],
    /// Line starts that declare one test case.
    pub test_markers: &'static [&'static str],
    /// Text that disables or skips a test.
    pub skip_markers: &'static [&'static str],
    /// Calls that check something, counted per line.
    pub assertions: &'static [&'static str],
    /// Environment for sandbox commands. Every command runs in a fresh
    /// container, so package caches live under /work, where the install
    /// step leaves them for the build and test steps.
    pub env: &'static [(&'static str, &'static str)],
}

pub const PROFILES: &[LanguageProfile] = &[
    LanguageProfile {
        language: Language::Python,
        name: "Python",
        extensions: &["py"],
        image: "python:3.13-slim",
        registries: &["pypi.org", "files.pythonhosted.org"],
        test_dirs: &["tests", "test"],
        test_suffixes: &["_test.py"],
        test_prefixes: &["test_"],
        test_markers: &["def test_", "async def test_"],
        skip_markers: &[
            "@pytest.mark.skip",
            "@unittest.skip",
            "pytest.skip(",
            "@pytest.mark.xfail",
        ],
        assertions: &["assert ", "self.assert", "pytest.raises", "assert_called"],
        env: &[
            ("PYTHONPATH", "/work/.pg-deps:/work:/work/src"),
            ("PIP_DISABLE_PIP_VERSION_CHECK", "1"),
            // /tmp is a small tmpfs; a large project's wheels do not fit.
            ("PIP_CACHE_DIR", "/work/.pg-cache/pip"),
            ("UV_CACHE_DIR", "/work/.pg-cache/uv-cache"),
            ("TMPDIR", "/work"),
        ],
    },
    LanguageProfile {
        language: Language::Typescript,
        name: "TypeScript",
        extensions: &["ts", "tsx", "mts", "cts"],
        image: "node:22-slim",
        registries: &["registry.npmjs.org"],
        test_dirs: &["__tests__", "test", "tests", "spec", "e2e"],
        test_suffixes: &[".test.ts", ".spec.ts", ".test.tsx", ".spec.tsx"],
        test_prefixes: &[],
        test_markers: &[
            "test(",
            "it(",
            "test.serial(",
            "test.skip(",
            "it.skip(",
            "test.only(",
            "it.only(",
            "xit(",
            "xtest(",
            "test.todo(",
            "test.failing(",
            "test.each(",
            "it.each(",
        ],
        skip_markers: &[".skip(", "xit(", "xtest(", "xdescribe(", "test.todo("],
        assertions: &[
            "expect(",
            "assert.",
            "assert(",
            "t.is(",
            "t.deepEqual(",
            "t.true(",
            "t.truthy(",
        ],
        env: &[("npm_config_cache", "/work/.pg-cache/npm")],
    },
    LanguageProfile {
        language: Language::Javascript,
        name: "JavaScript",
        extensions: &["js", "jsx", "mjs", "cjs"],
        image: "node:22-slim",
        registries: &["registry.npmjs.org"],
        test_dirs: &["__tests__", "test", "tests", "spec", "e2e"],
        test_suffixes: &[
            ".test.js",
            ".spec.js",
            ".test.jsx",
            ".spec.jsx",
            ".test.mjs",
        ],
        test_prefixes: &[],
        test_markers: &[
            "test(",
            "it(",
            "test.serial(",
            "test.skip(",
            "it.skip(",
            "test.only(",
            "it.only(",
            "xit(",
            "xtest(",
            "test.todo(",
            "test.each(",
            "it.each(",
        ],
        skip_markers: &[".skip(", "xit(", "xtest(", "xdescribe(", "test.todo("],
        assertions: &[
            "expect(",
            "assert.",
            "assert(",
            "t.is(",
            "t.deepEqual(",
            "t.true(",
            "t.truthy(",
        ],
        env: &[("npm_config_cache", "/work/.pg-cache/npm")],
    },
    LanguageProfile {
        language: Language::Rust,
        name: "Rust",
        extensions: &["rs"],
        image: "rust:1-slim",
        registries: &["crates.io", "index.crates.io", "static.crates.io"],
        test_dirs: &["tests"],
        test_suffixes: &["_test.rs"],
        test_prefixes: &[],
        test_markers: &["#[test]", "#[tokio::test", "#[rstest", "#[test_case"],
        skip_markers: &["#[ignore"],
        assertions: &[
            "assert!",
            "assert_eq!",
            "assert_ne!",
            "assert_matches!",
            "debug_assert",
        ],
        env: &[("CARGO_HOME", "/work/.pg-cache/cargo")],
    },
    LanguageProfile {
        language: Language::Go,
        name: "Go",
        extensions: &["go"],
        image: "golang:1.24",
        registries: &[
            "proxy.golang.org",
            "sum.golang.org",
            "storage.googleapis.com",
        ],
        test_dirs: &[],
        test_suffixes: &["_test.go"],
        test_prefixes: &[],
        test_markers: &["func Test", "func Fuzz", "func Example"],
        skip_markers: &["t.Skip(", "t.Skipf(", "t.SkipNow("],
        assertions: &[
            "t.Error",
            "t.Fatal",
            "assert.",
            "require.",
            "Expect(",
            "if got != want",
        ],
        env: &[
            // The checksum database cache lives under GOPATH; the image's /go is read-only.
            ("GOPATH", "/work/.pg-cache/go"),
            ("GOMODCACHE", "/work/.pg-cache/go/mod"),
            ("GOCACHE", "/work/.pg-cache/go/build"),
            ("GOFLAGS", "-mod=mod"),
            // /tmp is noexec in the sandbox; go test runs its binary from here.
            ("GOTMPDIR", "/work"),
        ],
    },
    LanguageProfile {
        language: Language::Java,
        name: "Java",
        extensions: &["java"],
        image: "maven:3-eclipse-temurin-21",
        registries: &[
            "repo.maven.apache.org",
            "repo1.maven.org",
            "plugins.gradle.org",
            "services.gradle.org",
            // Gradle wrapper distributions are GitHub release assets now:
            // services.gradle.org redirects there. Install steps only.
            "github.com",
            "release-assets.githubusercontent.com",
            "downloads.gradle.org",
            // plugins.gradle.org redirects artifact downloads here.
            "plugins-artifacts.gradle.org",
        ],
        test_dirs: &["test", "androidTest", "integrationTest"],
        test_suffixes: &["Test.java", "Tests.java", "IT.java", "TestCase.java"],
        test_prefixes: &[],
        test_markers: &[
            "@Test",
            "@ParameterizedTest",
            "@RepeatedTest",
            "@TestFactory",
        ],
        skip_markers: &[
            "@Disabled",
            "@Ignore",
            "assumeTrue(false",
            "Assumptions.abort(",
        ],
        assertions: &["assert", "verify(", "assertThat(", "Assertions.", "expect("],
        env: &[
            ("MAVEN_OPTS", "-Dmaven.repo.local=/work/.pg-cache/m2"),
            ("GRADLE_USER_HOME", "/work/.pg-cache/gradle"),
            // /tmp is noexec in the sandbox; JVM libraries that unpack native
            // code there (JNA for Testcontainers, Netty, SQLite) cannot load it.
            // Java takes user.home from the image's user database, whose home
            // is read-only here; the Maven and Gradle wrappers write under it.
            (
                "JAVA_TOOL_OPTIONS",
                "-Djava.io.tmpdir=/work -Duser.home=/work/.pg-cache/home",
            ),
            ("MAVEN_USER_HOME", "/work/.pg-cache/m2home"),
            // The maven image sets MAVEN_CONFIG=/root/.m2 for its own entrypoint;
            // a project's mvnw passes it to Maven as an argument.
            ("MAVEN_CONFIG", ""),
        ],
    },
    LanguageProfile {
        language: Language::Kotlin,
        name: "Kotlin",
        extensions: &["kt", "kts"],
        image: "gradle:8-jdk21",
        registries: &[
            "repo.maven.apache.org",
            "repo1.maven.org",
            "plugins.gradle.org",
            "services.gradle.org",
            // Gradle wrapper distributions are GitHub release assets now:
            // services.gradle.org redirects there. Install steps only.
            "github.com",
            "release-assets.githubusercontent.com",
            "downloads.gradle.org",
            // plugins.gradle.org redirects artifact downloads here.
            "plugins-artifacts.gradle.org",
            "dl.google.com",
            "maven.google.com",
        ],
        test_dirs: &["test", "androidTest", "commonTest", "jvmTest"],
        test_suffixes: &["Test.kt", "Tests.kt", "Spec.kt", "IT.kt"],
        test_prefixes: &[],
        test_markers: &[
            "@Test",
            "@ParameterizedTest",
            "test(\"",
            "should(\"",
            "\"should",
        ],
        skip_markers: &["@Disabled", "@Ignore", "xtest(", ".config(enabled = false"],
        assertions: &[
            "assert",
            "verify(",
            "shouldBe",
            "shouldEqual",
            "assertThat(",
            "expect(",
        ],
        env: &[
            ("MAVEN_OPTS", "-Dmaven.repo.local=/work/.pg-cache/m2"),
            ("GRADLE_USER_HOME", "/work/.pg-cache/gradle"),
            // /tmp is noexec in the sandbox; JVM libraries that unpack native
            // code there (JNA for Testcontainers, Netty, SQLite) cannot load it.
            // Java takes user.home from the image's user database, whose home
            // is read-only here; the Maven and Gradle wrappers write under it.
            (
                "JAVA_TOOL_OPTIONS",
                "-Djava.io.tmpdir=/work -Duser.home=/work/.pg-cache/home",
            ),
            ("MAVEN_USER_HOME", "/work/.pg-cache/m2home"),
            // The maven image sets MAVEN_CONFIG=/root/.m2 for its own entrypoint;
            // a project's mvnw passes it to Maven as an argument.
            ("MAVEN_CONFIG", ""),
        ],
    },
    LanguageProfile {
        language: Language::Php,
        name: "PHP",
        extensions: &["php"],
        image: "composer:2",
        registries: &[
            "repo.packagist.org",
            "packagist.org",
            "api.github.com",
            "codeload.github.com",
        ],
        test_dirs: &["tests", "test"],
        test_suffixes: &["Test.php"],
        test_prefixes: &[],
        test_markers: &[
            "public function test",
            "#[Test]",
            "/** @test */",
            "it(",
            "test(",
        ],
        skip_markers: &[
            "markTestSkipped(",
            "markTestIncomplete(",
            "->skip(",
            "#[Skip",
        ],
        assertions: &[
            "$this->assert",
            "self::assert",
            "expect(",
            "Assert::",
            "->assert",
        ],
        env: &[("COMPOSER_HOME", "/work/.pg-cache/composer")],
    },
    LanguageProfile {
        language: Language::Csharp,
        name: "C#",
        extensions: &["cs"],
        image: "mcr.microsoft.com/dotnet/sdk:9.0",
        registries: &["api.nuget.org", "globalcdn.nuget.org"],
        test_dirs: &["Tests", "Test", "tests", "test"],
        test_suffixes: &["Tests.cs", "Test.cs", "Specs.cs"],
        test_prefixes: &[],
        test_markers: &["[Fact", "[Theory", "[Test", "[TestMethod", "[TestCase"],
        skip_markers: &[
            "Skip =",
            "Skip=",
            "[Ignore",
            "Assert.Inconclusive(",
            "Assert.Ignore(",
        ],
        assertions: &["Assert.", ".Should()", "Verify(", "Expect("],
        env: &[
            ("NUGET_PACKAGES", "/work/.pg-cache/nuget"),
            ("DOTNET_CLI_TELEMETRY_OPTOUT", "1"),
            ("DOTNET_NOLOGO", "1"),
        ],
    },
    LanguageProfile {
        language: Language::Swift,
        name: "Swift",
        extensions: &["swift"],
        image: "swift:6.0",
        registries: &["github.com", "codeload.github.com", "swiftpackageindex.com"],
        test_dirs: &["Tests"],
        test_suffixes: &["Tests.swift", "Test.swift", "Spec.swift"],
        test_prefixes: &[],
        test_markers: &["func test", "@Test"],
        skip_markers: &["XCTSkip", ".disabled(", "throw XCTSkip("],
        assertions: &["XCTAssert", "#expect(", "#require(", "expect("],
        env: &[
            // /tmp is noexec in the sandbox; SwiftPM runs its compiled manifest from TMPDIR.
            ("TMPDIR", "/work"),
        ],
    },
    LanguageProfile {
        language: Language::Dart,
        name: "Dart",
        extensions: &["dart"],
        image: "dart:stable",
        registries: &["pub.dev", "storage.googleapis.com"],
        test_dirs: &["test", "integration_test"],
        test_suffixes: &["_test.dart"],
        test_prefixes: &[],
        test_markers: &["test(", "testWidgets(", "blocTest"],
        skip_markers: &["skip: true", "skip: '", "skip: \""],
        assertions: &["expect(", "expectLater(", "verify("],
        env: &[("PUB_CACHE", "/work/.pg-cache/pub")],
    },
    LanguageProfile {
        language: Language::Ruby,
        name: "Ruby",
        extensions: &["rb"],
        image: "ruby:3.3",
        registries: &["rubygems.org", "index.rubygems.org"],
        test_dirs: &["spec", "test"],
        test_suffixes: &["_spec.rb", "_test.rb"],
        test_prefixes: &["test_"],
        test_markers: &[
            "it \"",
            "it '",
            "it {",
            "test \"",
            "test '",
            "def test_",
            "specify ",
            // Skipped forms count as tests too, so a skip is not also a deletion.
            "xit \"",
            "xit '",
            "xspecify ",
            "pending \"",
        ],
        skip_markers: &[
            "skip ",
            "skip(",
            "xit ",
            "xit(",
            "pending ",
            "xdescribe",
            "xcontext",
        ],
        assertions: &["expect(", "assert", "refute", ".to eq", ".must_"],
        env: &[("BUNDLE_PATH", "/work/.pg-cache/bundle")],
    },
    LanguageProfile {
        language: Language::Cpp,
        name: "C/C++",
        extensions: &["c", "cc", "cpp", "cxx", "h", "hh", "hpp"],
        // gcc:14 has no CMake; this adds it, with Ninja and GoogleTest.
        image: concat!(
            "ghcr.io/neuroxyz/attestmr-sandbox-cpp:",
            env!("CARGO_PKG_VERSION")
        ),
        registries: &["github.com", "codeload.github.com"],
        test_dirs: &["test", "tests"],
        test_suffixes: &[
            "_test.cc",
            "_test.cpp",
            "_unittest.cc",
            "Test.cpp",
            "_tests.cpp",
        ],
        test_prefixes: &["test_"],
        test_markers: &[
            "TEST(",
            "TEST_F(",
            "TEST_P(",
            "TEST_CASE(",
            "SECTION(",
            "BOOST_AUTO_TEST_CASE(",
        ],
        skip_markers: &["GTEST_SKIP", "DISABLED_", "SKIP(", "[!hide]"],
        assertions: &[
            "EXPECT_",
            "ASSERT_",
            "REQUIRE(",
            "CHECK(",
            "BOOST_CHECK",
            "BOOST_REQUIRE",
            "assert(",
        ],
        env: &[],
    },
];

pub fn profile(language: Language) -> &'static LanguageProfile {
    // Every Language has an entry; the test below keeps it that way.
    PROFILES
        .iter()
        .find(|p| p.language == language)
        .unwrap_or(&PROFILES[0])
}

fn extension(path: &str) -> Option<&str> {
    let name = path.rsplit('/').next().unwrap_or(path);
    name.rsplit_once('.').map(|(_, e)| e)
}

/// The language of a source file, by extension.
pub fn language_for_path(path: &str) -> Option<Language> {
    let ext = extension(path)?.to_ascii_lowercase();
    PROFILES
        .iter()
        .find(|p| p.extensions.contains(&ext.as_str()))
        .map(|p| p.language)
}

/// A test file for its language's usual conventions.
pub fn is_test_path(path: &str) -> bool {
    let Some(lang) = language_for_path(path) else {
        return false;
    };
    let p = profile(lang);
    let name = path.rsplit('/').next().unwrap_or(path);
    let dirs: Vec<&str> = path.split('/').collect();
    let in_test_dir = dirs[..dirs.len().saturating_sub(1)]
        .iter()
        // Test projects in .NET (`Orders.Tests/`) and Gradle (`src/test/`).
        .any(|d| {
            p.test_dirs.contains(d)
                || d.ends_with(".Tests")
                || d.ends_with(".Test")
                || d.ends_with("Tests") && lang == Language::Swift
        });
    in_test_dir
        || p.test_suffixes.iter().any(|s| name.ends_with(s))
        || p.test_prefixes.iter().any(|s| name.starts_with(s))
}

/// Environment for sandbox commands of a project in these languages.
/// The package registries the given languages install from, in profile
/// order without repeats.
pub fn registries_for(languages: &[Language]) -> Vec<String> {
    let mut hosts: Vec<String> = Vec::new();
    for l in languages {
        for h in profile(*l).registries {
            if !hosts.iter().any(|x| x == h) {
                hosts.push((*h).to_owned());
            }
        }
    }
    hosts
}

pub fn sandbox_env(languages: &[Language]) -> std::collections::BTreeMap<String, String> {
    let langs: &[Language] = if languages.is_empty() {
        &[Language::Python]
    } else {
        languages
    };
    let mut env = std::collections::BTreeMap::new();
    for l in langs {
        for (k, v) in profile(*l).env {
            env.entry((*k).to_owned())
                .or_insert_with(|| (*v).to_owned());
        }
    }
    env
}

/// Languages whose hidden tests call functions directly; the others get
/// black-box tests against the service's HTTP endpoints.
pub fn has_function_tests(language: Language) -> bool {
    matches!(
        language,
        Language::Python | Language::Typescript | Language::Javascript
    )
}

/// Maven's resolver ignores HTTPS_PROXY and the JVM proxy properties and
/// reads proxies only from settings.xml, so the install step writes one from
/// the sandbox's proxy address (or an empty one without a proxy).
pub const MAVEN_PROXY_SETTINGS: &str = r#"mkdir -p /work/.pg-cache && p=${HTTPS_PROXY#*://} && p=${p%%/*} && if [ -n "$p" ]; then printf '<settings><proxies><proxy><id>attestmr</id><active>true</active><protocol>https</protocol><host>%s</host><port>%s</port></proxy><proxy><id>attestmr-http</id><active>true</active><protocol>http</protocol><host>%s</host><port>%s</port></proxy></proxies></settings>' "${p%:*}" "${p##*:}" "${p%:*}" "${p##*:}"; else printf '<settings/>'; fi > /work/.pg-cache/m2-settings.xml &&"#;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_language_has_a_profile_once() {
        let all = [
            Language::Python,
            Language::Typescript,
            Language::Javascript,
            Language::Rust,
            Language::Go,
            Language::Java,
            Language::Kotlin,
            Language::Php,
            Language::Csharp,
            Language::Swift,
            Language::Dart,
            Language::Ruby,
            Language::Cpp,
        ];
        for l in all {
            assert_eq!(
                PROFILES.iter().filter(|p| p.language == l).count(),
                1,
                "{l:?}"
            );
        }
        assert_eq!(PROFILES.len(), all.len());
    }

    #[test]
    fn test_files_across_languages() {
        for (path, yes) in [
            ("pkg/orders/service_test.go", true),
            ("pkg/orders/service.go", false),
            ("src/test/java/com/acme/OrderServiceTest.java", true),
            ("src/main/java/com/acme/OrderService.java", false),
            ("app/src/androidTest/kotlin/LoginTest.kt", true),
            ("tests/Feature/InvoiceTest.php", true),
            ("app/Http/Controllers/InvoiceController.php", false),
            ("Orders.Tests/OrderServiceTests.cs", true),
            ("Orders/OrderService.cs", false),
            ("Tests/AppTests/LoginTests.swift", true),
            ("Sources/App/Login.swift", false),
            ("test/widget_test.dart", true),
            ("lib/main.dart", false),
            ("spec/models/user_spec.rb", true),
            ("app/models/user.rb", false),
            ("tests/parser_test.cc", true),
            ("src/parser.cc", false),
            ("src/__tests__/cart.test.tsx", true),
            ("tests/test_api.py", true),
        ] {
            assert_eq!(is_test_path(path), yes, "{path}");
        }
    }
}
