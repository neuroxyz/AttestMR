# Languages and frameworks

`attestmr init` reads the repository and writes a configuration with its
languages, build tool, frameworks, install, build and test commands,
sensitive paths and migration folders. Nothing from the repository is run
while detecting.

## What runs for each language

| Language | Build tools detected | Frameworks detected | Tests and build | Cheating detector | Hidden tests |
|---|---|---|---|---|---|
| Python | pip, Poetry, uv | Django, FastAPI, Flask | yes | full | functions, HTTP, CLI |
| TypeScript / JavaScript | npm, pnpm, Yarn | Next.js, Nuxt, Angular, SvelteKit, Remix, NestJS, Express, React, Vue, React Native | yes | full | functions, HTTP, CLI |
| Rust | Cargo | Actix Web, Axum, Rocket | yes | full | functions (`cargo test`), HTTP, CLI |
| Go | Go modules | Gin, Echo, Fiber, Chi | yes | text rules | functions (`go test`), HTTP, CLI |
| Java | Maven, Gradle | Spring Boot, Quarkus, Micronaut | yes | text rules | functions (JUnit), HTTP, CLI |
| Kotlin | Gradle | Spring Boot, Ktor, Android | yes (Android: JVM unit tests) | text rules | functions (JUnit), HTTP, CLI |
| PHP | Composer | Laravel, Symfony | yes | text rules | functions (PHPUnit), HTTP, CLI |
| C# | dotnet | ASP.NET Core, .NET MAUI | yes | text rules | functions (xUnit), HTTP, CLI |
| Swift | SwiftPM | Vapor, Xcode apps (detected) | SwiftPM packages | text rules | functions (XCTest), HTTP, CLI |
| Dart | dart, Flutter | Flutter | yes (`flutter test`) | text rules | functions (`dart test`), HTTP, CLI |
| Ruby | Bundler | Ruby on Rails, Sinatra | yes | text rules | functions (RSpec, Minitest), HTTP, CLI |
| C / C++ | CMake, Make | — | yes | text rules | HTTP, CLI |

"Full" cheating detection reads the syntax tree: it pairs tests between
versions, follows renames, and catches hard-coded outputs and special-cased
inputs. "Text rules" catch deleted and skipped tests, removed assertions and
assertions that cannot fail, using each language's test markers (`@Test`,
`func Test`, `[Fact]`, `it "..."`, `TEST(`, ...) and skip markers
(`@Disabled`, `t.Skip(`, `markTestSkipped`, `Skip =`, `xit`, `GTEST_SKIP`,
...).

Hidden acceptance tests for languages other than Python, TypeScript and C/C++
are written in the project's own language and test framework when the
contract has functions to call. Each test is a new file at its own path
(e.g. `src/test/java/com/acme/Req001C2DiscountTest.java` or
`orders/req001_c2_discount_test.go`), compiled and run with the project's
build, in its own image and next to its services:

- Before sealing, each test runs on the base branch. It must fail there,
  either by assertion or because a name from the contract does not exist
  yet. A test that passes there checks nothing new. A test that fails to
  compile for another reason, or that fails at run time because it calls a
  name neither the code nor the contract has (`undefined method`,
  `Call to undefined function`, `isn't defined`), guessed at the code. Both
  are regenerated once, then dropped.
- On the coder's branch, a test that fails or does not compile fails its
  criterion. A branch that does not build fails every criterion.
- The merge request gets the tests at their own paths, so the project's
  test command runs them from then on.

There are no stubs in these languages, so a test that fails on the base
branch for the right reason is the strongest check available. The judge
model still reviews each test against its criterion.

A contract of only HTTP endpoints or CLI commands gets black-box tests in
Python against the HTTP endpoints in the spec. The
project is installed and built in its own image, then started with
`serve_command` in a second container that the tests reach as `app` over a
private network with no internet. `init` fills in `serve_command` for Spring
Boot, Laravel, Django, Flask, Rails, ASP.NET Core and Next.js; set it for
other services. CLI commands in the contract are tested through a small
bridge in the application's container (see "Hidden tests for command-line
programs" below). Requirements with neither an HTTP endpoint nor a CLI
command stay unverified and are listed as such in the report.
`crates/attestmr-spec/tests/black_box_live.rs` checks this against a Go
service: the correct branch passes and an off-by-one fails.

## What does not run in the sandbox

The sandbox runs Linux containers. That rules out:

- **iOS and macOS apps.** Xcode builds and simulator tests need macOS. Swift
  packages (`Package.swift`) are built and tested; the app target is
  reviewed and checked statically, not run.
- **Android instrumented tests** (`androidTest`) need an emulator. JVM unit
  tests (`testDebugUnitTest`) run, in an image with the Android SDK.
- **Flutter integration tests on devices.** Widget and unit tests run, in a
  Flutter image such as `ghcr.io/cirruslabs/flutter:stable`.
- **.NET MAUI platform targets.** Shared libraries and their tests run.

`init` writes these limits into the configuration as comments when it finds
such a project.

The sandbox's root filesystem is read-only. `/tmp` is a size-limited,
writable tmpfs where native libraries can be loaded (JNA, Netty, SQLite
unpack theirs there), and `/home` is a small writable tmpfs, so tools that
keep settings under the image user's home work unchanged. Build and test
steps set no `JAVA_TOOL_OPTIONS`, so a test that starts another `java`
process and compares its output sees only that process's output.

PHP applications often need extensions the `composer` image lacks (`intl`,
`gd`, `soap`, `xsl`, `bcmath`, `pdo_mysql`, `pcntl`). When `composer.json`
requires one, `init` sets `php` to the AttestMR PHP sandbox image, which
has them and Composer. When the PHPUnit configuration is not at the root
(Magento's is `dev/tests/unit/phpunit.xml.dist`), `init` passes it with
`-c`.

## Checked end to end

`crates/attestmr-quality/tests/languages_live.rs` builds a small project in
each of Go, Java (Maven), Kotlin (Gradle), PHP, C#, Ruby, Dart, Swift and
C/C++, detects it, and runs the detected install, build and test commands in
the real sandbox: install through the egress proxy, everything else offline.
All nine pass (`ATTESTMR_LANG_E2E=1 cargo test -p attestmr-quality --test
languages_live`).

On large real projects, `init` and `doctor` install, build and test in the
sandbox with the detected configuration:

| Project | Result |
|---|---|
| Saleor (Django, Postgres, Valkey) | install from `uv.lock`, related tests and coverage pass |
| Magento 2 (PHP) | 27,434 unit tests run; 2 fail by design: one downloads an image from the internet (tests have no network), one lowers PHP's memory limit below what the whole suite in one process already uses |
| Broadleaf Commerce (Java, Maven) | install from its own Maven repository, build and the module's tests pass on the JDK its compiler plugin targets (17) |

Things the sandbox does for this, so you don't have to:

- `/tmp` is not executable in the sandbox, so Go and SwiftPM build in
  `/work` instead (`GOTMPDIR`, `TMPDIR`).
- Maven and Gradle ignore `HTTPS_PROXY`. Install steps also set
  `JAVA_TOOL_OPTIONS` with the proxy, and the Maven install step writes a
  `settings.xml` with it.
- Maven's `dependency:go-offline` and Gradle's `dependencies` do not fetch
  everything an offline test run needs. The Maven install step also lets
  Surefire resolve its test provider by selecting no test method, and the
  Gradle one downloads every resolvable configuration. No project test runs
  while the network is on.
- `dotnet` gets the solution or project path when none is at the root.

## Images and package caches

Every language has a default image (`golang:1.24`,
`maven:3-eclipse-temurin-21`, `composer:2`,
`mcr.microsoft.com/dotnet/sdk:9.0`, ...). Set `[sandbox.images]` to use
others; languages you leave out keep the default.

Each command runs in a fresh container, so package caches are kept under
`/work/.pg-cache` (Go module cache, Maven and Gradle repositories, NuGet,
pub, Bundler, Cargo). The install step, the only one with network access,
fills them, and the offline build and test steps read them.

## Breaking API changes

The test step compares the API before and after the change: OpenAPI
documents (`openapi.*`, `swagger.*`, YAML or JSON), GraphQL schemas
(`.graphql`), and the exported functions and classes of the changed code
files. Removed endpoints, removed response fields, newly required request
fields or parameters, changed types, removed GraphQL fields, newly required
arguments, removed exports and changed signatures are listed. They block the
merge request unless a requirement asks for a breaking change ("breaking
change", "deprecate", "remove the endpoint", ...). `attestmr check` lists
them too.

When `project.serve_command` is set, each OpenAPI break is also shown on
the running service. From the old document, AttestMR builds the call an old
client makes: path and required query parameters, and a body with only the
fields the old document required. That call runs against the old code and
the new code, through the same runner as the hidden tests. The report says
"Shown" when the call works on the old code and fails on the new (an error
status, or a response missing the field or with another type). It says "Not
shown" when the call already failed on the old code, for example because it
needs authentication, or when it still works on the new code.

For endpoints behind authentication, give the calls test credentials:

```toml
[policy.api.headers]
Authorization = "env:ATTESTMR_TEST_API_TOKEN"   # read from the environment
```

Values that start with `env:` are read from that environment variable, so
the configuration file holds no secret. The values are registered with the
redactor before any call, reach only the sandbox, and are written into the
generated calls hex-encoded, so test failure messages cannot quote them.

## Hidden tests for command-line programs

For languages without Python or TypeScript conventions, hidden tests of
`cli_command` contract items are black-box Python tests. The program runs
in its own image, in a service container next to the tests, behind a small
bridge that runs `project.cli_command` once per call with the test's
arguments and input and returns exit code, stdout and stderr. The bridge
exists in Perl, Python and PHP, so it works in Debian, Ubuntu and Alpine
based images. Set `project.cli_command` to the built program, for example
`/work/.pg-cache/cart` after `go build -o /work/.pg-cache/cart .`.
