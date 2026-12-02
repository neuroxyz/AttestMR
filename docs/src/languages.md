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
| Rust | Cargo | Actix Web, Axum, Rocket | yes | full | HTTP, CLI |
| Go | Go modules | Gin, Echo, Fiber, Chi | yes | text rules | HTTP, CLI |
| Java | Maven, Gradle | Spring Boot, Quarkus, Micronaut | yes | text rules | HTTP, CLI |
| Kotlin | Gradle | Spring Boot, Ktor, Android | yes (Android: JVM unit tests) | text rules | HTTP, CLI |
| PHP | Composer | Laravel, Symfony | yes | text rules | HTTP, CLI |
| C# | dotnet | ASP.NET Core, .NET MAUI | yes | text rules | HTTP, CLI |
| Swift | SwiftPM | Vapor, Xcode apps (detected) | SwiftPM packages | text rules | HTTP, CLI |
| Dart | dart, Flutter | Flutter | yes (`flutter test`) | text rules | HTTP, CLI |
| Ruby | Bundler | Ruby on Rails, Sinatra | yes | text rules | HTTP, CLI |
| C / C++ | CMake, Make | — | yes | text rules | CLI |

"Full" cheating detection reads the syntax tree: it pairs tests between
versions, follows renames, and catches hard-coded outputs and special-cased
inputs. "Text rules" catch deleted and skipped tests, removed assertions and
assertions that cannot fail, using each language's test markers (`@Test`,
`func Test`, `[Fact]`, `it "..."`, `TEST(`, ...) and skip markers
(`@Disabled`, `t.Skip(`, `markTestSkipped`, `Skip =`, `xit`, `GTEST_SKIP`,
...).

Hidden acceptance tests for languages other than Python and TypeScript are
black-box tests against the HTTP endpoints or CLI commands in the spec.
They need `serve_command` or `cli_command`, which `init` fills in for Spring
Boot, Laravel, Django, Flask, Rails, ASP.NET Core and Next.js.

## Dependency checks

New and changed dependencies are looked up in their registry: PyPI, npm,
crates.io, the Go module proxy, Maven Central (Maven and Gradle), Packagist,
NuGet, pub.dev and RubyGems. A package that does not exist, the usual sign
of a name a model made up, blocks the merge request. Recently published and
little-downloaded packages are flagged. Maven Central and NuGet do not
publish first-release dates cheaply, so only existence (and NuGet's total
downloads) is checked there. Typo checks against popular names need a
popularity list, which ships for PyPI, npm and crates.io.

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

## Checked end to end

`crates/attestmr-quality/tests/languages_live.rs` builds a small project in
each of Go, Java (Maven), Kotlin (Gradle), PHP, C#, Ruby, Dart, Swift and
C/C++, detects it, and runs the detected install, build and test commands in
the real sandbox: install through the egress proxy, everything else offline.
All nine pass (`ATTESTMR_LANG_E2E=1 cargo test -p attestmr-quality --test
languages_live`).

Things the sandbox does for this, so you don't have to:

- `/tmp` is not executable in the sandbox, so Go and SwiftPM build in
  `/work` instead (`GOTMPDIR`, `TMPDIR`).
- Maven and Gradle ignore `HTTPS_PROXY`. Network steps also set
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
