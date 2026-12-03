//! What a repository is made of: languages, build tools, frameworks, the
//! commands that install, build and test it, and the paths that deserve
//! extra care. `attestmr init` writes a working configuration from this, so a
//! team sees value before spending an afternoon on setup.
//!
//! Detection reads files only; it never runs anything from the repository.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::LazyLock;

use attestmr_core::config::Language;
use attestmr_core::languages::{language_for_path, profile};
use regex::Regex;
use serde::Serialize;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Framework {
    pub name: &'static str,
    pub language: Language,
    /// The file and text that gave it away.
    pub evidence: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct ProjectProfile {
    /// Most source code first.
    pub languages: Vec<Language>,
    pub build_tools: Vec<&'static str>,
    pub frameworks: Vec<Framework>,
    pub install_commands: Vec<String>,
    pub build_commands: Vec<String>,
    pub test_commands: Vec<String>,
    pub lint_commands: Vec<String>,
    /// Starts the service on `serve_port`, when the framework makes that plain.
    pub serve_command: Option<String>,
    pub serve_port: Option<u16>,
    pub sensitive: Vec<String>,
    /// Folders with database migrations.
    pub migrations: Vec<String>,
    /// `postgres`, `mysql` or `sqlite`, from configuration and drivers.
    pub database: Option<&'static str>,
    /// OpenAPI, GraphQL and protobuf files that describe an API.
    pub api_specs: Vec<String>,
    pub codeowners: Option<String>,
    /// Things the person should know, e.g. what cannot run in the sandbox.
    pub notes: Vec<String>,
    /// Parts of a monorepo with their own build, each detected on its own.
    pub components: Vec<DetectedComponent>,
    /// The Java release the build pins (toolchain, `release`, `java.version`):
    /// the sandbox image must provide that JDK.
    pub java_version: Option<u32>,
    /// Databases, caches and brokers from the repository's Compose file.
    pub services: Vec<DetectedService>,
    /// Images the tests start themselves (Testcontainers), without tags so
    /// an upgrade does not need a configuration change.
    pub container_images: Vec<String>,
    /// Environment the test commands need in the sandbox.
    pub env: BTreeMap<String, String>,
    /// The Python release the project pins, when not the sandbox's default.
    pub python_version: Option<String>,
    /// Package repositories the build declares beyond the default registries.
    pub repository_hosts: Vec<String>,
    /// PHP extensions `composer.json` requires that the default `composer`
    /// image lacks; the project then needs the PHP sandbox image.
    pub php_extensions: Vec<String>,
    /// The configuration reaches services on `localhost` and no two of them
    /// share a port, so they can share one network namespace.
    pub shared_localhost: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DetectedService {
    pub name: String,
    pub image: String,
    pub env: BTreeMap<String, String>,
}

/// Infrastructure images tests commonly need. Other Compose entries are
/// usually the application's own services or tooling, which would start the
/// whole system rather than what the tests depend on.
const INFRASTRUCTURE: &[&str] = &[
    "postgres",
    "postgis",
    "mysql",
    "mariadb",
    "percona",
    "mongo",
    "mongodb",
    "redis",
    "valkey",
    "rabbitmq",
    "kafka",
    "cp-kafka",
    "zookeeper",
    "cp-zookeeper",
    "elasticsearch",
    "opensearch",
    "memcached",
    "minio",
    "localstack",
    "mailhog",
    "mailpit",
    "nats",
    "cassandra",
    "neo4j",
    "clickhouse-server",
    "mssql-server-linux",
];

fn compose_services(repo: &Repo) -> Vec<DetectedService> {
    // The root first, then where projects keep their development stack.
    let Some(file) = ["", ".devcontainer/", "docker/", "deploy/", "dev/"]
        .iter()
        .flat_map(|dir| {
            [
                "docker-compose.yml",
                "docker-compose.yaml",
                "compose.yml",
                "compose.yaml",
            ]
            .map(|f| format!("{dir}{f}"))
        })
        .find(|f| repo.has(f))
    else {
        return Vec::new();
    };
    let Ok(doc) = serde_norway::from_str::<serde_json::Value>(&repo.read(&file)) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for (name, svc) in doc["services"].as_object().into_iter().flatten() {
        let Some(image) = svc["image"].as_str() else {
            continue;
        };
        let base = image.rsplit('/').next().unwrap_or(image);
        let base = base.split([':', '@']).next().unwrap_or(base);
        if svc.get("build").is_some() || !INFRASTRUCTURE.contains(&base) {
            continue;
        }
        let mut env = BTreeMap::new();
        match &svc["environment"] {
            serde_json::Value::Object(m) => {
                for (k, v) in m {
                    if let Some(v) = v
                        .as_str()
                        .map(String::from)
                        .or_else(|| (!v.is_null()).then(|| v.to_string()))
                    {
                        env.insert(k.clone(), v);
                    }
                }
            }
            serde_json::Value::Array(a) => {
                for kv in a.iter().filter_map(serde_json::Value::as_str) {
                    if let Some((k, v)) = kv.split_once('=') {
                        env.insert(k.to_owned(), v.to_owned());
                    }
                }
            }
            _ => {}
        }
        out.push(DetectedService {
            name: name.clone(),
            image: image.to_owned(),
            env,
        });
    }
    out
}

/// Test extras of `[project.optional-dependencies]` and the requirements of
/// the test or dev dependency groups, from a pyproject.toml.
fn python_test_dependencies(pyproject: &str) -> (Vec<String>, Vec<String>) {
    let Ok(doc) = pyproject.parse::<toml::Table>() else {
        return (Vec::new(), Vec::new());
    };
    const NAMES: &[&str] = &["test", "tests", "testing", "dev"];
    let extras: Vec<String> = doc
        .get("project")
        .and_then(|p| p.get("optional-dependencies"))
        .and_then(|o| o.as_table())
        .map(|t| {
            NAMES
                .iter()
                .filter(|n| t.contains_key(**n))
                .map(|n| (*n).to_owned())
                .collect()
        })
        .unwrap_or_default();
    let mut groups = Vec::new();
    if let Some(table) = doc.get("dependency-groups").and_then(|g| g.as_table()) {
        let mut seen = BTreeSet::new();
        let mut stack: Vec<String> = NAMES
            .iter()
            .filter(|n| table.contains_key(**n))
            .map(|n| (*n).to_owned())
            .collect();
        while let Some(name) = stack.pop() {
            if !seen.insert(name.clone()) {
                continue;
            }
            for item in table
                .get(&name)
                .and_then(|v| v.as_array())
                .into_iter()
                .flatten()
            {
                match item {
                    toml::Value::String(req) => groups.push(req.clone()),
                    toml::Value::Table(t) => {
                        if let Some(inc) = t.get("include-group").and_then(|v| v.as_str()) {
                            stack.push(inc.to_owned());
                        }
                    }
                    _ => {}
                }
            }
        }
    }
    (extras, groups)
}

/// The newest Python a pyproject.toml's `requires-python` (or a
/// `.python-version` file) allows, when it is not the sandbox's default.
fn python_version(repo: &Repo) -> Option<String> {
    let pinned = repo.read(".python-version");
    let pinned = pinned.trim();
    if let Some(v) = pinned
        .split('.')
        .take(2)
        .collect::<Vec<_>>()
        .join(".")
        .strip_prefix("3.")
    {
        if !v.is_empty() && v.chars().all(|c| c.is_ascii_digit()) {
            return Some(format!("3.{v}"));
        }
    }
    let doc = repo.read("pyproject.toml").parse::<toml::Table>().ok()?;
    let spec = doc
        .get("project")?
        .get("requires-python")?
        .as_str()?
        .to_owned();
    let minor = |v: &str| -> Option<u32> {
        let mut parts = v.trim().trim_end_matches(".*").split('.');
        (parts.next()? == "3").then_some(())?;
        parts.next()?.parse().ok()
    };
    let mut low = 0u32;
    let mut high = u32::MAX;
    for clause in spec.split(',') {
        let c = clause.trim();
        if let Some(v) = c.strip_prefix(">=") {
            low = low.max(minor(v)?);
        } else if let Some(v) = c.strip_prefix("<=") {
            high = high.min(minor(v)? + 1);
        } else if let Some(v) = c.strip_prefix('<') {
            // `<3.13` excludes 3.13; `<3.13.2` still allows 3.13.
            let exact = v.trim().matches('.').count() >= 2;
            high = high.min(minor(v)? + u32::from(exact));
        } else if let Some(v) = c.strip_prefix("~=").or_else(|| c.strip_prefix("==")) {
            low = low.max(minor(v)?);
            high = high.min(minor(v)? + 1);
        } else if let Some(v) = c.strip_prefix('>') {
            low = low.max(minor(v)? + 1);
        }
    }
    // The sandbox's default is 3.13; newer releases are taken as they come.
    let chosen = (9..=13).rev().find(|m| *m >= low && *m < high)?;
    (chosen != 13).then(|| format!("3.{chosen}"))
}

/// Extensions the `composer:2` image has, besides PHP's built-in ones.
const COMPOSER_IMAGE_EXTENSIONS: &[&str] = &[
    "bz2",
    "ctype",
    "curl",
    "dom",
    "fileinfo",
    "filter",
    "hash",
    "iconv",
    "json",
    "libxml",
    "mbstring",
    "mysqlnd",
    "openssl",
    "pcre",
    "pdo",
    "pdo_sqlite",
    "phar",
    "posix",
    "random",
    "readline",
    "reflection",
    "session",
    "simplexml",
    "sodium",
    "spl",
    "sqlite3",
    "standard",
    "tokenizer",
    "xml",
    "xmlreader",
    "xmlwriter",
    "zip",
    "zlib",
    "date",
    "core",
    "opcache",
];

/// `ext-*` requirements of the root `composer.json` the composer image lacks.
fn php_extensions(repo: &Repo) -> Vec<String> {
    let Ok(v) = serde_json::from_str::<serde_json::Value>(&repo.read("composer.json")) else {
        return Vec::new();
    };
    let mut out: Vec<String> = ["require", "require-dev"]
        .iter()
        .filter_map(|k| v[*k].as_object())
        .flat_map(|o| o.keys())
        .filter_map(|k| k.strip_prefix("ext-"))
        .map(str::to_ascii_lowercase)
        .filter(|e| !COMPOSER_IMAGE_EXTENSIONS.contains(&e.as_str()))
        .collect();
    out.sort();
    out.dedup();
    out
}

/// The PHPUnit configuration to pass with `-c` when none is at the root,
/// as in Magento (`dev/tests/unit/phpunit.xml.dist`): the shallowest one,
/// unit tests first.
fn phpunit_config(repo: &Repo) -> Option<String> {
    let names = ["phpunit.xml", "phpunit.xml.dist", "phpunit.dist.xml"];
    if names.iter().any(|n| repo.has(n)) {
        return None;
    }
    let mut found: Vec<&String> = repo
        .files
        .iter()
        .filter(|f| {
            let name = f.rsplit('/').next().unwrap_or(f);
            names.contains(&name) && !f.starts_with("vendor/") && !f.contains("/vendor/")
        })
        .collect();
    found.sort_by_key(|f| {
        (
            !f.to_ascii_lowercase().contains("unit"),
            f.matches('/').count(),
            f.len(),
        )
    });
    found.first().map(|f| (*f).clone())
}

/// Java release pinned by a Gradle or Maven build.
fn java_version(repo: &Repo) -> Option<u32> {
    static PATTERNS: LazyLock<Vec<Regex>> = LazyLock::new(|| {
        [
            r"JavaLanguageVersion\.of\(\s*(\d+)\s*\)",
            r"(?:source|target)Compatibility\s*=\s*['\x22]?(?:JavaVersion\.VERSION_)?(?:1[._])?(\d+)",
            r"jvmToolchain\(\s*(\d+)\s*\)",
            r"<java\.version>\s*(?:1\.)?(\d+)\s*</java\.version>",
            r"<maven\.compiler\.release>\s*(\d+)\s*<",
            r"<maven\.compiler\.(?:source|target)>\s*(?:1\.)?(\d+)\s*<",
            r"<release>\s*(\d+)\s*</release>",
            // maven-compiler-plugin's own `<source>17</source>`, as in
            // Broadleaf Commerce.
            r"<(?:source|target)>\s*(?:1\.)?(\d+)\s*</(?:source|target)>",
        ]
        .iter()
        .filter_map(|p| Regex::new(p).ok())
        .collect()
    });
    for name in ["build.gradle.kts", "build.gradle", "pom.xml"] {
        let text = repo.read(name);
        for re in PATTERNS.iter() {
            if let Some(v) = re.captures(&text).and_then(|c| c[1].parse::<u32>().ok()) {
                if (8..=30).contains(&v) {
                    return Some(v);
                }
            }
        }
    }
    None
}

/// A folder with its own build in a monorepo.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DetectedComponent {
    pub name: String,
    /// Relative to the repository root.
    pub path: String,
    pub profile: Box<ProjectProfile>,
}

/// Folders that hold samples, fixtures or docs rather than parts of the product.
const NOT_COMPONENTS: &[&str] = &[
    "test", "tests", "testdata", "fixtures", "examples", "example", "samples", "docs", "e2e",
];

fn ecosystem(manifest: &str) -> &'static str {
    match manifest {
        "pom.xml" | "build.gradle" | "build.gradle.kts" => "jvm",
        "package.json" => "node",
        "go.mod" => "go",
        "pyproject.toml" | "setup.py" | "requirements.txt" => "python",
        "Cargo.toml" => "rust",
        "composer.json" => "php",
        "Gemfile" => "ruby",
        "pubspec.yaml" => "dart",
        "Package.swift" => "swift",
        "CMakeLists.txt" => "cpp",
        _ if manifest.ends_with(".csproj") => "dotnet",
        _ => "",
    }
}

/// Ecosystems whose root build already includes its sub-folders: a Maven
/// parent with modules, a Gradle build with settings, a Cargo or npm
/// workspace, a Go workspace, a .NET solution.
fn aggregated(repo: &Repo) -> Vec<&'static str> {
    let mut out = Vec::new();
    if repo.read("pom.xml").contains("<modules>")
        || repo.has("settings.gradle")
        || repo.has("settings.gradle.kts")
    {
        out.push("jvm");
    }
    if repo.read("Cargo.toml").contains("[workspace]") {
        out.push("rust");
    }
    if repo.read("package.json").contains("\"workspaces\"")
        || repo.has("pnpm-workspace.yaml")
        || repo.has("lerna.json")
    {
        out.push("node");
    }
    if repo.has("go.work") {
        out.push("go");
    }
    if repo
        .files
        .iter()
        .any(|f| !f.contains('/') && f.ends_with(".sln"))
    {
        out.push("dotnet");
    }
    out
}

/// Folders with a build of their own, shallowest first. A folder inside
/// another component, or a module of an aggregating root build, is not one.
fn find_components(repo: &Repo) -> Vec<DetectedComponent> {
    let aggregated = aggregated(repo);
    let root_ecosystems: Vec<&str> = repo
        .files
        .iter()
        .filter(|f| !f.contains('/'))
        .map(|f| ecosystem(f))
        .filter(|e| !e.is_empty())
        .collect();
    let mut dirs: Vec<(String, &'static str)> = Vec::new();
    for f in &repo.files {
        let Some((dir, name)) = f.rsplit_once('/') else {
            continue;
        };
        let eco = ecosystem(name);
        if eco.is_empty() || dir.split('/').count() > 3 {
            continue;
        }
        if dir.split('/').any(|seg| NOT_COMPONENTS.contains(&seg)) {
            continue;
        }
        // A module of the root's own build is part of the root project.
        if aggregated.contains(&eco) {
            continue;
        }
        if !dirs.iter().any(|(d, _)| d == dir) {
            dirs.push((dir.to_owned(), eco));
        }
    }
    dirs.sort_by_key(|(d, _)| (d.matches('/').count(), d.clone()));
    let mut kept: Vec<(String, &'static str)> = Vec::new();
    for (d, e) in dirs {
        if kept.iter().any(|(k, _)| d.starts_with(&format!("{k}/"))) {
            continue;
        }
        kept.push((d, e));
    }
    // One sub-project next to a root build of the same kind is a layout,
    // not a second project.
    if kept.is_empty() || (kept.len() == 1 && root_ecosystems.contains(&kept[0].1)) {
        return Vec::new();
    }
    let mut out: Vec<DetectedComponent> = Vec::new();
    for (d, _) in kept {
        let profile = detect_one(&repo.root.join(&d), false);
        if profile.languages.is_empty() {
            continue;
        }
        let mut name = d.rsplit('/').next().unwrap_or(&d).to_owned();
        if out.iter().any(|c| c.name == name) {
            name = d.replace('/', "-");
        }
        out.push(DetectedComponent {
            name,
            path: d,
            profile: Box::new(profile),
        });
    }
    out.sort_by(|a, b| a.path.cmp(&b.path));
    out
}

/// Directories that are never the project's own source.
const SKIP_DIRS: &[&str] = &[
    "node_modules",
    "vendor",
    "target",
    "build",
    "dist",
    ".git",
    ".venv",
    "venv",
    "__pycache__",
    ".gradle",
    ".idea",
    "Pods",
    "DerivedData",
    ".dart_tool",
    "bin",
    "obj",
    ".next",
    ".nuxt",
    "coverage",
    ".pg-cache",
    ".pg-deps",
];

/// Caps keep detection fast on monorepos.
const MAX_FILES: usize = 20_000;
// Java and Kotlin sources sit deep (module/src/main/java/com/acme/app/web/…);
// the file cap bounds the walk on very large repositories.
const MAX_DEPTH: usize = 16;

struct Repo<'a> {
    root: &'a Path,
    /// Repository-relative paths, `/`-separated.
    files: Vec<String>,
}

impl Repo<'_> {
    fn read(&self, rel: &str) -> String {
        std::fs::read_to_string(self.root.join(rel)).unwrap_or_default()
    }
    fn has(&self, rel: &str) -> bool {
        self.files.iter().any(|f| f == rel)
    }
    /// Files with this name anywhere (manifests of subprojects too).
    fn named(&self, name: &str) -> Vec<&String> {
        self.files
            .iter()
            .filter(|f| f.rsplit('/').next() == Some(name))
            .collect()
    }
    fn ending(&self, suffix: &str) -> Vec<&String> {
        self.files.iter().filter(|f| f.ends_with(suffix)).collect()
    }
    /// The first manifest (by shallowest path) whose text contains `needle`.
    fn find_in(&self, names: &[&str], needle: &str) -> Option<String> {
        let mut candidates: Vec<&String> = names.iter().flat_map(|n| self.named(n)).collect();
        candidates.sort_by_key(|p| p.matches('/').count());
        candidates
            .into_iter()
            .find(|p| {
                self.read(p)
                    .to_ascii_lowercase()
                    .contains(&needle.to_ascii_lowercase())
            })
            .map(|p| format!("{p} mentions {needle}"))
    }
}

fn list_files(root: &Path) -> Vec<String> {
    let mut out = Vec::new();
    let walker = ignore::WalkBuilder::new(root)
        .hidden(false)
        .max_depth(Some(MAX_DEPTH))
        .filter_entry(|e| {
            let name = e.file_name().to_string_lossy();
            !(e.file_type().is_some_and(|t| t.is_dir()) && SKIP_DIRS.contains(&name.as_ref()))
        })
        .build();
    for entry in walker.flatten() {
        if out.len() >= MAX_FILES {
            break;
        }
        let path = entry.path();
        // Xcode projects are directories; keep them as entries.
        if entry.file_type().is_some_and(|t| t.is_dir())
            && !path.extension().is_some_and(|e| e == "xcodeproj")
        {
            continue;
        }
        if let Ok(rel) = path.strip_prefix(root) {
            let rel = rel.to_string_lossy().replace('\\', "/");
            if !rel.is_empty() {
                out.push(rel);
            }
        }
    }
    out.sort();
    out
}

fn rank_languages(repo: &Repo) -> Vec<Language> {
    let mut bytes: BTreeMap<Language, u64> = BTreeMap::new();
    for f in &repo.files {
        if let Some(l) = language_for_path(f) {
            let size = std::fs::metadata(repo.root.join(f))
                .map(|m| m.len())
                .unwrap_or(0);
            *bytes.entry(l).or_default() += size.max(1);
        }
    }
    // Plain JavaScript next to TypeScript is usually configuration.
    if bytes.contains_key(&Language::Typescript) {
        if let Some(js) = bytes.get(&Language::Javascript).copied() {
            if js < bytes[&Language::Typescript] {
                bytes.remove(&Language::Javascript);
            }
        }
    }
    let total: u64 = bytes.values().sum();
    let mut langs: Vec<(Language, u64)> = bytes
        .into_iter()
        // Below 3% it is tooling or a vendored snippet, not a language of the project.
        .filter(|(_, b)| total == 0 || *b * 100 >= total * 3)
        .collect();
    langs.sort_by_key(|(_, b)| std::cmp::Reverse(*b));
    langs.into_iter().map(|(l, _)| l).collect()
}

/// (framework, language, manifest names, text in the manifest)
const FRAMEWORKS: &[(&str, Language, &[&str], &str)] = &[
    (
        "Django",
        Language::Python,
        &[
            "requirements.txt",
            "pyproject.toml",
            "setup.py",
            "Pipfile",
            "manage.py",
        ],
        "django",
    ),
    (
        "FastAPI",
        Language::Python,
        &["requirements.txt", "pyproject.toml", "setup.py", "Pipfile"],
        "fastapi",
    ),
    (
        "Flask",
        Language::Python,
        &["requirements.txt", "pyproject.toml", "setup.py", "Pipfile"],
        "flask",
    ),
    (
        "Next.js",
        Language::Typescript,
        &["package.json"],
        "\"next\"",
    ),
    ("Nuxt", Language::Typescript, &["package.json"], "\"nuxt\""),
    (
        "Angular",
        Language::Typescript,
        &["package.json"],
        "\"@angular/core\"",
    ),
    (
        "SvelteKit",
        Language::Typescript,
        &["package.json"],
        "\"@sveltejs/kit\"",
    ),
    (
        "Remix",
        Language::Typescript,
        &["package.json"],
        "\"@remix-run/",
    ),
    (
        "NestJS",
        Language::Typescript,
        &["package.json"],
        "\"@nestjs/core\"",
    ),
    (
        "Express",
        Language::Javascript,
        &["package.json"],
        "\"express\"",
    ),
    (
        "React",
        Language::Typescript,
        &["package.json"],
        "\"react\"",
    ),
    ("Vue", Language::Typescript, &["package.json"], "\"vue\""),
    (
        "React Native",
        Language::Typescript,
        &["package.json"],
        "\"react-native\"",
    ),
    (
        "Spring Boot",
        Language::Java,
        &["pom.xml", "build.gradle", "build.gradle.kts"],
        "spring-boot",
    ),
    (
        "Quarkus",
        Language::Java,
        &["pom.xml", "build.gradle", "build.gradle.kts"],
        "io.quarkus",
    ),
    (
        "Micronaut",
        Language::Java,
        &["pom.xml", "build.gradle", "build.gradle.kts"],
        "io.micronaut",
    ),
    (
        "Android",
        Language::Kotlin,
        &["build.gradle", "build.gradle.kts"],
        "com.android.application",
    ),
    (
        "Android library",
        Language::Kotlin,
        &["build.gradle", "build.gradle.kts"],
        "com.android.library",
    ),
    (
        "Ktor",
        Language::Kotlin,
        &["build.gradle", "build.gradle.kts"],
        "io.ktor",
    ),
    (
        "Laravel",
        Language::Php,
        &["composer.json"],
        "laravel/framework",
    ),
    (
        "Symfony",
        Language::Php,
        &["composer.json"],
        "symfony/framework-bundle",
    ),
    (
        "ASP.NET Core",
        Language::Csharp,
        &[],
        "Microsoft.NET.Sdk.Web",
    ),
    (".NET MAUI", Language::Csharp, &[], "Microsoft.Maui"),
    ("Vapor", Language::Swift, &["Package.swift"], "vapor/vapor"),
    ("Flutter", Language::Dart, &["pubspec.yaml"], "sdk: flutter"),
    (
        "Ruby on Rails",
        Language::Ruby,
        &["Gemfile"],
        "gem \"rails\"",
    ),
    ("Ruby on Rails", Language::Ruby, &["Gemfile"], "gem 'rails'"),
    ("Sinatra", Language::Ruby, &["Gemfile"], "sinatra"),
    ("Gin", Language::Go, &["go.mod"], "gin-gonic/gin"),
    ("Echo", Language::Go, &["go.mod"], "labstack/echo"),
    ("Fiber", Language::Go, &["go.mod"], "gofiber/fiber"),
    ("Chi", Language::Go, &["go.mod"], "go-chi/chi"),
    ("Actix Web", Language::Rust, &["Cargo.toml"], "actix-web"),
    ("Axum", Language::Rust, &["Cargo.toml"], "axum"),
    ("Rocket", Language::Rust, &["Cargo.toml"], "rocket"),
];

fn frameworks(repo: &Repo) -> Vec<Framework> {
    let mut out: Vec<Framework> = Vec::new();
    let mut add = |name: &'static str, language: Language, evidence: String| {
        if !out.iter().any(|f| f.name == name) {
            out.push(Framework {
                name,
                language,
                evidence,
            });
        }
    };
    for (name, lang, manifests, needle) in FRAMEWORKS {
        let manifests: Vec<&str> = if manifests.is_empty() {
            // .NET: the project files have varying names.
            repo.ending(".csproj")
                .into_iter()
                .map(String::as_str)
                .collect()
        } else {
            manifests.to_vec()
        };
        let hit = if manifests.iter().any(|m| m.ends_with(".csproj")) {
            manifests
                .iter()
                .find(|p| repo.read(p).contains(needle))
                .map(|p| format!("{p} mentions {needle}"))
        } else {
            repo.find_in(&manifests, needle)
        };
        if let Some(evidence) = hit {
            add(name, *lang, evidence);
        }
    }
    if repo.has("manage.py") {
        add("Django", Language::Python, "manage.py".into());
    }
    if repo.has("artisan") && repo.has("composer.json") {
        add("Laravel", Language::Php, "artisan".into());
    }
    if let Some(m) = repo.named("AndroidManifest.xml").first() {
        add("Android", Language::Kotlin, (*m).clone());
    }
    if let Some(x) = repo.files.iter().find(|f| f.ends_with(".xcodeproj")) {
        add("iOS/macOS app (Xcode)", Language::Swift, x.clone());
    }
    for name in ["next.config.js", "next.config.mjs", "next.config.ts"] {
        if repo.has(name) {
            add("Next.js", Language::Typescript, name.into());
        }
    }
    // A meta-framework implies its base; list only the more specific one.
    let names: Vec<&str> = out.iter().map(|f| f.name).collect();
    let implied: &[(&str, &str)] = &[
        ("Next.js", "React"),
        ("Remix", "React"),
        ("Nuxt", "Vue"),
        ("Android", "Android library"),
    ];
    let drop: Vec<&str> = implied
        .iter()
        .filter(|(a, _)| names.contains(a))
        .map(|(_, b)| *b)
        .collect();
    out.retain(|f| !drop.contains(&f.name));
    out
}

fn has_framework(fws: &[Framework], name: &str) -> bool {
    fws.iter().any(|f| f.name == name)
}

#[derive(Default)]
struct Commands {
    tools: Vec<&'static str>,
    install: Vec<String>,
    build: Vec<String>,
    test: Vec<String>,
    lint: Vec<String>,
    serve: Option<(String, u16)>,
    notes: Vec<String>,
}

fn package_scripts(repo: &Repo) -> BTreeMap<String, String> {
    serde_json::from_str::<serde_json::Value>(&repo.read("package.json"))
        .ok()
        .and_then(|v| v.get("scripts").cloned())
        .and_then(|s| serde_json::from_value(s).ok())
        .unwrap_or_default()
}

fn commands_for(language: Language, repo: &Repo, fws: &[Framework], c: &mut Commands) {
    match language {
        Language::Python => {
            let mut deps: Vec<String> = Vec::new();
            if repo.has("requirements.txt") {
                deps.push("-r requirements.txt".into());
            }
            for extra in [
                "requirements-dev.txt",
                "requirements/dev.txt",
                "requirements-test.txt",
                "dev-requirements.txt",
            ] {
                if repo.has(extra) {
                    deps.push(format!("-r {extra}"));
                }
            }
            if deps.is_empty() && (repo.has("pyproject.toml") || repo.has("setup.py")) {
                let (extras, groups) = python_test_dependencies(&repo.read("pyproject.toml"));
                deps.push(if extras.is_empty() {
                    ".".into()
                } else {
                    format!("'.[{}]'", extras.join(","))
                });
                // Dependency groups (uv, PEP 735) are not installed by `pip
                // install .`; their packages are listed instead, which any
                // pip understands.
                deps.extend(
                    groups
                        .into_iter()
                        .map(|g| format!("'{}'", g.replace('\'', ""))),
                );
            }
            deps.push("pytest".into());
            c.tools.push(if repo.has("poetry.lock") {
                "poetry"
            } else if repo.has("uv.lock") {
                "uv"
            } else {
                "pip"
            });
            if repo.has("uv.lock") && !repo.has("requirements.txt") {
                // The lock is the only set of versions known to fit together;
                // installing exactly it needs no resolution, which pip can
                // get wrong for projects that rely on uv's overrides.
                c.install.push(
                    "pip install --quiet --target /work/.pg-cache/uv uv && PYTHONPATH=/work/.pg-cache/uv python -m uv export --frozen --all-groups --all-extras --no-hashes --no-emit-project --quiet -o /work/.pg-cache/requirements.txt && pip install --quiet --no-deps --target /work/.pg-deps -r /work/.pg-cache/requirements.txt pytest".into(),
                );
            } else {
                c.install.push(format!(
                    "pip install --quiet --target /work/.pg-deps {}",
                    deps.join(" ")
                ));
            }
            if has_framework(fws, "Django")
                && repo.has("manage.py")
                && !repo.read("pyproject.toml").contains("pytest-django")
            {
                c.test.push("python manage.py test".into());
                c.serve = Some((
                    "python manage.py runserver 0.0.0.0:8000 --noreload".into(),
                    8000,
                ));
            } else {
                c.test
                    .push("python -m pytest -q -p no:cacheprovider".into());
            }
            if has_framework(fws, "Flask") && c.serve.is_none() {
                c.serve = Some((
                    "python -m flask run --host 0.0.0.0 --port 8000".into(),
                    8000,
                ));
            }
            if repo.read("pyproject.toml").contains("[tool.ruff") {
                c.lint.push("python -m ruff check .".into());
            }
        }
        Language::Typescript | Language::Javascript => {
            if !repo.has("package.json") {
                return;
            }
            let (tool, install, run) = if repo.has("pnpm-lock.yaml") {
                (
                    "pnpm",
                    "corepack pnpm install --frozen-lockfile",
                    "corepack pnpm",
                )
            } else if repo.has("yarn.lock") {
                (
                    "yarn",
                    "corepack yarn install --frozen-lockfile",
                    "corepack yarn",
                )
            } else if repo.has("package-lock.json") {
                ("npm", "npm ci --no-audit --no-fund", "npm run")
            } else {
                ("npm", "npm install --no-audit --no-fund", "npm run")
            };
            if !c.tools.contains(&tool) {
                c.tools.push(tool);
                c.install.push(install.into());
                let scripts = package_scripts(repo);
                if scripts.contains_key("build") {
                    c.build.push(format!("{run} build"));
                }
                if scripts
                    .get("test")
                    .is_some_and(|t| !t.contains("no test specified"))
                {
                    c.test.push(format!("{run} test"));
                }
                if scripts.contains_key("lint") {
                    c.lint.push(format!("{run} lint"));
                }
                if has_framework(fws, "Next.js") && scripts.contains_key("start") {
                    c.serve = Some((format!("{run} start -- -p 3000"), 3000));
                }
            }
        }
        Language::Rust => {
            c.tools.push("cargo");
            c.install.push("cargo fetch --locked || cargo fetch".into());
            c.build.push("cargo build --offline --all-targets".into());
            c.test.push("cargo test --offline".into());
            c.lint.push("cargo clippy --offline --all-targets".into());
        }
        Language::Go => {
            c.tools.push("go");
            c.install.push("go mod download".into());
            c.build.push("go build ./...".into());
            c.test.push("go test ./...".into());
            c.lint.push("go vet ./...".into());
        }
        Language::Java | Language::Kotlin => {
            if c.tools.contains(&"maven") || c.tools.contains(&"gradle") {
                return;
            }
            let gradle = repo.has("build.gradle")
                || repo.has("build.gradle.kts")
                || repo.has("settings.gradle")
                || repo.has("settings.gradle.kts");
            if repo.has("pom.xml") && !gradle {
                c.tools.push("maven");
                let mvn = if repo.has("mvnw") { "sh mvnw" } else { "mvn" };
                // go-offline misses the provider Surefire resolves when tests
                // run. Selecting the test classes but no method makes Surefire
                // resolve it and run nothing: discovery loads classes without
                // initialising them, so no project code runs on the network.
                c.install.push(format!(
                    "{MAVEN_PROXY_SETTINGS} {mvn} -B -q -s /work/.pg-cache/m2-settings.xml dependency:go-offline -DexcludeGroupIds=org.eclipse.m2e test -Dtest='*#attestmrResolveOnly' -Dsurefire.failIfNoSpecifiedTests=false"
                ));
                c.test.push(format!("{mvn} -B -o test"));
                if has_framework(fws, "Spring Boot") {
                    c.serve = Some((format!("{mvn} -B -o spring-boot:run -Dspring-boot.run.arguments=--server.port=8080"), 8080));
                }
            } else if gradle {
                c.tools.push("gradle");
                let gw = if repo.has("gradlew") {
                    "sh gradlew"
                } else {
                    "gradle"
                };
                c.install.push(format!("{GRADLE_RESOLVE_SCRIPT} {gw} --no-daemon -q -I /work/.pg-cache/attestmr-resolve.gradle attestmrResolve testClasses"));
                if has_framework(fws, "Android") || has_framework(fws, "Android library") {
                    c.test
                        .push(format!("{gw} --no-daemon --offline testDebugUnitTest"));
                    c.notes.push("Android: unit tests run on the JVM in the sandbox; instrumented tests (androidTest) need an emulator and are not run. The image needs the Android SDK; set [sandbox.images] kotlin to one that has it.".into());
                } else {
                    c.test.push(format!("{gw} --no-daemon --offline test"));
                }
                if has_framework(fws, "Spring Boot") {
                    c.serve = Some((
                        format!("{gw} --no-daemon --offline bootRun --args=--server.port=8080"),
                        8080,
                    ));
                }
            }
        }
        Language::Php => {
            c.tools.push("composer");
            c.install
                .push("composer install --no-interaction --no-progress --prefer-dist".into());
            if has_framework(fws, "Laravel") {
                c.test.push("php artisan test".into());
                c.serve = Some(("php artisan serve --host 0.0.0.0 --port 8000".into(), 8000));
            } else if repo.has("vendor/bin/pest")
                || repo.read("composer.json").contains("pestphp/pest")
            {
                c.test.push("vendor/bin/pest".into());
            } else {
                match phpunit_config(repo) {
                    Some(cfg) => c.test.push(format!("vendor/bin/phpunit -c {cfg}")),
                    None => c.test.push("vendor/bin/phpunit".into()),
                }
            }
        }
        Language::Csharp => {
            c.tools.push("dotnet");
            // dotnet needs a solution or project when none is at the root.
            let mut slns = repo.ending(".sln");
            slns.sort_by_key(|p| p.matches('/').count());
            let projects = repo.ending(".csproj");
            let root_has_one = repo
                .files
                .iter()
                .any(|f| !f.contains('/') && (f.ends_with(".sln") || f.ends_with(".csproj")));
            // Without a solution, the test projects: they reference the
            // libraries, so restoring and building them covers everything.
            let test_projects: Vec<&String> = projects
                .iter()
                .copied()
                .filter(|p| {
                    let t = repo.read(p);
                    ["Microsoft.NET.Test.Sdk", "xunit", "NUnit", "MSTest"]
                        .iter()
                        .any(|m| t.contains(m))
                })
                .collect();
            let targets: Vec<String> = match (slns.first(), projects.as_slice()) {
                _ if root_has_one => vec![String::new()],
                (Some(sln), _) => vec![format!(" {sln}")],
                (None, [only]) => vec![format!(" {only}")],
                (None, _) if !test_projects.is_empty() => {
                    test_projects.iter().map(|p| format!(" {p}")).collect()
                }
                _ => vec![String::new()],
            };
            let all = |cmd: &str| {
                targets
                    .iter()
                    .map(|t| format!("{cmd}{t}"))
                    .collect::<Vec<_>>()
                    .join(" && ")
            };
            c.install.push(all("dotnet restore"));
            c.build.push(all("dotnet build --no-restore"));
            c.test.push(all("dotnet test --no-restore"));
            if has_framework(fws, "ASP.NET Core") {
                c.serve = Some((
                    "dotnet run --no-restore --urls http://0.0.0.0:8080".into(),
                    8080,
                ));
            }
            if has_framework(fws, ".NET MAUI") {
                c.notes.push(".NET MAUI: mobile targets need platform SDKs; only the shared libraries and their tests run in the sandbox.".into());
            }
        }
        Language::Swift => {
            if repo.has("Package.swift") {
                c.tools.push("swiftpm");
                c.install.push("swift package resolve".into());
                c.build.push("swift build".into());
                c.test.push("swift test".into());
            }
            if fws.iter().any(|f| f.name.starts_with("iOS")) {
                c.notes.push("iOS/macOS app: Xcode builds and simulator tests need a macOS runner, and AttestMR's sandbox runs Linux containers. Swift packages (Package.swift) are built and tested; the app target is reviewed but not run.".into());
            }
        }
        Language::Dart => {
            if has_framework(fws, "Flutter") {
                c.tools.push("flutter");
                c.install.push("flutter pub get".into());
                c.test.push("flutter test".into());
                c.lint.push("flutter analyze".into());
                c.notes.push("Flutter: widget and unit tests run in the sandbox (set [sandbox.images] dart to a Flutter image, e.g. ghcr.io/cirruslabs/flutter:stable); integration tests on devices are not run.".into());
            } else {
                c.tools.push("dart");
                c.install.push("dart pub get".into());
                c.test.push("dart test".into());
                c.lint.push("dart analyze".into());
            }
        }
        Language::Ruby => {
            c.tools.push("bundler");
            c.install.push("bundle install --jobs 4".into());
            let rspec = repo.files.iter().any(|f| f.starts_with("spec/"))
                || repo.read("Gemfile").contains("rspec");
            if rspec {
                c.test.push("bundle exec rspec".into());
            } else if has_framework(fws, "Ruby on Rails") {
                c.test.push("bin/rails test".into());
            } else {
                c.test.push("bundle exec rake test".into());
            }
            if has_framework(fws, "Ruby on Rails") {
                c.serve = Some(("bin/rails server -b 0.0.0.0 -p 3000".into(), 3000));
            }
        }
        Language::Cpp => {
            if repo.has("CMakeLists.txt") {
                c.tools.push("cmake");
                c.build
                    .push("cmake -S . -B build && cmake --build build -j".into());
                c.test
                    .push("ctest --test-dir build --output-on-failure".into());
            } else if repo.has("Makefile") {
                c.tools.push("make");
                c.build.push("make".into());
                c.test.push("make test".into());
            }
        }
    }
}

pub use attestmr_core::languages::MAVEN_PROXY_SETTINGS;

/// Gradle's `dependencies` task resolves metadata, not files. This init
/// script downloads every resolvable configuration so the offline build and
/// test steps find them; no project code runs.
const GRADLE_RESOLVE_SCRIPT: &str = r#"mkdir -p /work/.pg-cache && printf '%s\n' 'allprojects { tasks.register("attestmrResolve") { doLast { configurations.findAll { it.canBeResolved }.each { c -> try { c.resolve() } catch (Exception e) { } } } } }' > /work/.pg-cache/attestmr-resolve.gradle &&"#;

const SENSITIVE_WORDS: &[&str] = &[
    "auth",
    "login",
    "session",
    "payment",
    "payments",
    "billing",
    "checkout",
    "security",
    "crypto",
    "permissions",
    "admin",
];

fn sensitive_paths(repo: &Repo, migrations: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut push = |g: String| {
        if !out.contains(&g) {
            out.push(g);
        }
    };
    for f in &repo.files {
        for dir in f.split('/').rev().skip(1) {
            let d = dir.to_ascii_lowercase();
            if SENSITIVE_WORDS.contains(&d.as_str()) {
                push(format!("**/{dir}/**"));
            }
        }
    }
    for m in migrations {
        push(format!("{m}/**"));
    }
    for (path, glob) in [
        (".github/workflows", ".github/workflows/**"),
        (".gitlab-ci.yml", ".gitlab-ci.yml"),
        ("Dockerfile", "**/Dockerfile"),
        ("terraform", "**/*.tf"),
    ] {
        if repo.files.iter().any(|f| {
            f.starts_with(path) || f.ends_with(path) || (path == "terraform" && f.ends_with(".tf"))
        }) {
            push(glob.into());
        }
    }
    out
}

/// The database the application uses, from the files that name it: compose
/// files, env examples, framework settings and database drivers.
fn database(repo: &Repo) -> Option<&'static str> {
    const FILES: &[&str] = &[
        "docker-compose.yml",
        "docker-compose.yaml",
        "compose.yml",
        "compose.yaml",
        ".env.example",
        ".env.sample",
        ".env.dist",
        "application.properties",
        "application.yml",
        "application.yaml",
        "settings.py",
        "schema.prisma",
        "config/database.yml",
        "appsettings.json",
        "go.mod",
        "package.json",
        "Gemfile",
        "composer.json",
        "requirements.txt",
        "pyproject.toml",
        "Cargo.toml",
        "pom.xml",
        "build.gradle",
        "build.gradle.kts",
        "pubspec.yaml",
    ];
    // (database, signals), most specific first.
    const SIGNS: &[(&str, &[&str])] = &[
        (
            "postgres",
            &[
                "image: postgres",
                "image: \"postgres",
                "DB_CONNECTION=pgsql",
                "postgres://",
                "postgresql://",
                "jdbc:postgresql",
                "django.db.backends.postgresql",
                "provider = \"postgresql\"",
                "adapter: postgresql",
                "UseNpgsql",
                "Npgsql",
                "github.com/lib/pq",
                "jackc/pgx",
                "\"pg\":",
                "psycopg",
                "asyncpg",
                "gem 'pg'",
                "gem \"pg\"",
                "postgresql</artifactId>",
                "org.postgresql",
            ],
        ),
        (
            "mysql",
            &[
                "image: mysql",
                "image: mariadb",
                "image: \"mysql",
                "DB_CONNECTION=mysql",
                "mysql://",
                "jdbc:mysql",
                "jdbc:mariadb",
                "django.db.backends.mysql",
                "provider = \"mysql\"",
                "adapter: mysql2",
                "UseMySql",
                "Pomelo.EntityFrameworkCore.MySql",
                "go-sql-driver/mysql",
                "\"mysql2\":",
                "mysqlclient",
                "PyMySQL",
                "gem 'mysql2'",
                "mysql-connector",
                "mariadb-java-client",
            ],
        ),
        (
            "sqlserver",
            &[
                "image: mcr.microsoft.com/mssql",
                "image: \"mcr.microsoft.com/mssql",
                "DB_CONNECTION=sqlsrv",
                "jdbc:sqlserver",
                "mssql-jdbc",
                "'ENGINE': 'mssql'",
                "provider = \"sqlserver\"",
                "adapter: sqlserver",
                "UseSqlServer",
                "EntityFrameworkCore.SqlServer",
                "go-mssqldb",
                "\"mssql\":",
                "\"tedious\":",
                "activerecord-sqlserver-adapter",
            ],
        ),
        (
            "sqlite",
            &[
                "DB_CONNECTION=sqlite",
                "sqlite://",
                "sqlite:///",
                "django.db.backends.sqlite3",
                "provider = \"sqlite\"",
                "adapter: sqlite3",
                "UseSqlite",
                "mattn/go-sqlite3",
                "\"better-sqlite3\":",
                "\"sqlite3\":",
                "gem 'sqlite3'",
                "sqflite",
                "xerial</groupId>",
            ],
        ),
    ];
    let mut text = String::new();
    for name in FILES {
        for f in repo.named(name).into_iter().take(3) {
            text.push_str(&repo.read(f));
            text.push('\n');
        }
    }
    SIGNS
        .iter()
        .find(|(_, signs)| signs.iter().any(|s| text.contains(s)))
        .map(|(db, _)| *db)
}

fn migrations(repo: &Repo) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for f in &repo.files {
        let dir = f.rsplit_once('/').map(|(d, _)| d).unwrap_or("");
        // Prisma keeps each migration in its own folder.
        let dir = match dir.find("prisma/migrations/") {
            Some(i) => &dir[..i + "prisma/migrations".len()],
            None => dir,
        };
        let is_migration_dir = dir.ends_with("migrations")
            || dir.ends_with("db/migrate")
            || dir.ends_with("database/migrations")
            || dir.ends_with("db/migration")
            || dir.ends_with("prisma/migrations")
            || dir.contains("/Migrations")
            || dir.ends_with("alembic/versions");
        if is_migration_dir && !out.iter().any(|d| d == dir) {
            out.push(dir.to_owned());
        }
    }
    out
}

fn api_specs(repo: &Repo) -> Vec<String> {
    repo.files
        .iter()
        .filter(|f| {
            let name = f.rsplit('/').next().unwrap_or(f).to_ascii_lowercase();
            ((name.starts_with("openapi") || name.starts_with("swagger"))
                && (name.ends_with(".yaml") || name.ends_with(".yml") || name.ends_with(".json")))
                || name.ends_with(".graphql")
                || name.ends_with(".graphqls")
                || name.ends_with(".proto")
        })
        .cloned()
        .collect()
}

/// Hosts of the package repositories a project declares beyond its
/// language's default registry: Maven `<repository>` and
/// `<pluginRepository>`, Gradle `maven { url }`, Composer `repositories`,
/// `.npmrc` registries, and pip or uv index URLs. Installs that need them
/// fail behind the egress proxy unless they are allowed.
pub fn declared_repository_hosts(root: &Path) -> Vec<String> {
    static URL: LazyLock<Option<Regex>> =
        LazyLock::new(|| Regex::new(r#"https?://([A-Za-z0-9.-]+\.[A-Za-z]{2,})(?::\d+)?"#).ok());
    static MAVEN_REPO: LazyLock<Option<Regex>> = LazyLock::new(|| {
        Regex::new(r"(?s)<(?:repository|pluginRepository|snapshotRepository)>.*?</(?:repository|pluginRepository|snapshotRepository)>").ok()
    });
    static GRADLE_REPO: LazyLock<Option<Regex>> = LazyLock::new(|| {
        Regex::new(r#"(?s)maven\s*(?:\(\s*["']|\{[^}]*?url\s*(?:=\s*)?(?:uri\s*\()?\s*["'])(https?://[^"']+)"#).ok()
    });
    let (Some(url), Some(maven), Some(gradle)) =
        (URL.as_ref(), MAVEN_REPO.as_ref(), GRADLE_REPO.as_ref())
    else {
        return Vec::new();
    };
    let mut hosts = BTreeSet::new();
    let mut add = |text: &str| {
        for c in url.captures_iter(text) {
            hosts.insert(c[1].to_ascii_lowercase());
        }
    };
    let walker = ignore::WalkBuilder::new(root)
        .hidden(false)
        .max_depth(Some(4))
        .build();
    for entry in walker.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        let wanted = matches!(
            name.as_str(),
            "pom.xml"
                | "build.gradle"
                | "build.gradle.kts"
                | "settings.gradle"
                | "settings.gradle.kts"
                | "composer.json"
                | ".npmrc"
                | "pip.conf"
                | "pyproject.toml"
                | "uv.toml"
                | "requirements.txt"
                | "requirements-dev.txt"
        );
        if !wanted || entry.path().components().any(|c| c.as_os_str() == ".git") {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(entry.path()) else {
            continue;
        };
        match name.as_str() {
            "pom.xml" => {
                for m in maven.find_iter(&text) {
                    add(m.as_str());
                }
            }
            n if n.contains("gradle") => {
                for c in gradle.captures_iter(&text) {
                    add(&c[1]);
                }
            }
            "composer.json" => {
                if let Ok(v) = serde_json::from_str::<serde_json::Value>(&text) {
                    let repos = &v["repositories"];
                    let list: Vec<&serde_json::Value> = match repos {
                        serde_json::Value::Array(a) => a.iter().collect(),
                        serde_json::Value::Object(o) => o.values().collect(),
                        _ => Vec::new(),
                    };
                    for r in list {
                        if let Some(u) = r["url"].as_str() {
                            add(u);
                        }
                    }
                }
            }
            ".npmrc" => {
                for l in text.lines().filter(|l| l.contains("registry")) {
                    add(l);
                }
            }
            "pyproject.toml" | "uv.toml" => {
                if let Ok(v) = toml::from_str::<toml::Table>(&text).map(toml::Value::Table) {
                    let indexes = v
                        .get("tool")
                        .and_then(|t| t.get("uv"))
                        .or(Some(&v))
                        .and_then(|u| u.get("index"))
                        .and_then(|i| i.as_array())
                        .cloned()
                        .unwrap_or_default();
                    for i in indexes {
                        if let Some(u) = i.get("url").and_then(|u| u.as_str()) {
                            add(u);
                        }
                    }
                }
            }
            _ => {
                for l in text
                    .lines()
                    .filter(|l| l.contains("index-url") || l.contains("index_url"))
                {
                    add(l);
                }
            }
        }
    }
    hosts.into_iter().filter(|h| h != "localhost").collect()
}

/// Whether the project is an application rather than a library: it starts
/// a service (`serve_command`, its own or a component's), or the checkout at
/// `root` uses a web application framework.
pub fn is_application(project: &attestmr_core::config::ProjectConfig, root: &Path) -> bool {
    const APP_FRAMEWORKS: &[&str] = &[
        "Django",
        "FastAPI",
        "Flask",
        "Spring Boot",
        "Quarkus",
        "Micronaut",
        "Ktor",
        "Rails",
        "Sinatra",
        "Laravel",
        "Symfony",
        "ASP.NET Core",
        "Express",
        "NestJS",
        "Next.js",
        "Nuxt",
        "SvelteKit",
        "Remix",
        "Gin",
        "Echo",
        "Fiber",
        "Chi",
        "Actix Web",
        "Axum",
        "Rocket",
        "Vapor",
    ];
    project.serve_command.is_some()
        || project.components.iter().any(|c| c.serve_command.is_some())
        || detect_one(root, false)
            .frameworks
            .iter()
            .any(|f| APP_FRAMEWORKS.contains(&f.name))
}

pub fn detect(root: &Path) -> ProjectProfile {
    detect_one(root, true)
}

fn detect_one(root: &Path, with_components: bool) -> ProjectProfile {
    let repo = Repo {
        root,
        files: list_files(root),
    };
    let languages = rank_languages(&repo);
    let fws = frameworks(&repo);
    let mut c = Commands::default();
    for l in &languages {
        commands_for(*l, &repo, &fws, &mut c);
    }
    let migrations = migrations(&repo);
    let codeowners = [
        "CODEOWNERS",
        ".github/CODEOWNERS",
        "docs/CODEOWNERS",
        ".gitlab/CODEOWNERS",
    ]
    .into_iter()
    .find(|p| repo.has(p))
    .map(String::from);
    let mut notes = c.notes;
    for l in &languages {
        if !matches!(
            l,
            Language::Python | Language::Typescript | Language::Javascript
        ) {
            notes.push(format!(
                "{}: hidden acceptance tests are black-box Python tests against the HTTP endpoints in the spec, with the service started by serve_command in its own container.",
                profile(*l).name
            ));
            break;
        }
    }
    let components = if with_components {
        let found = find_components(&repo);
        if found.is_empty() {
            let modules = maven_app_modules(&repo, &c.install, &c.test);
            // An aggregator POM has no application of its own to start.
            if !modules.is_empty() {
                c.serve = None;
            }
            modules
        } else {
            found
        }
    } else {
        Vec::new()
    };
    let mut profile = ProjectProfile {
        languages,
        build_tools: c.tools,
        frameworks: fws,
        install_commands: c.install,
        build_commands: c.build,
        test_commands: c.test,
        lint_commands: c.lint,
        serve_command: c.serve.as_ref().map(|s| s.0.clone()),
        serve_port: c.serve.map(|s| s.1),
        sensitive: sensitive_paths(&repo, &migrations),
        database: database(&repo),
        migrations,
        api_specs: api_specs(&repo),
        codeowners,
        notes,
        components,
        java_version: java_version(&repo),
        services: if with_components {
            compose_services(&repo)
        } else {
            Vec::new()
        },
        container_images: testcontainer_images(&repo),
        env: test_env(&repo),
        python_version: python_version(&repo),
        php_extensions: php_extensions(&repo),
        repository_hosts: if with_components {
            declared_repository_hosts(repo.root)
        } else {
            Vec::new()
        },
        shared_localhost: false,
    };
    if with_components {
        profile.shared_localhost = shares_localhost(&repo, &profile);
    }
    profile
}

/// Port a stock service image listens on.
fn image_port(image: &str) -> Option<u16> {
    let base = image.rsplit('/').next().unwrap_or(image);
    let base = base.split([':', '@']).next().unwrap_or(base);
    Some(match base {
        "postgres" | "postgis" => 5432,
        "mysql" | "mariadb" | "percona" => 3306,
        "redis" | "valkey" | "redis-stack-server" => 6379,
        "mongo" => 27017,
        "rabbitmq" => 5672,
        "elasticsearch" | "opensearch" => 9200,
        "memcached" => 11211,
        "nats" => 4222,
        "mssql-server-linux" | "server" => 1433,
        "cassandra" => 9042,
        "neo4j" => 7687,
        "clickhouse-server" => 8123,
        "kafka" | "cp-kafka" => 9092,
        "zookeeper" | "cp-zookeeper" => 2181,
        "minio" => 9000,
        _ => return None,
    })
}

/// Whether application settings point at services on `localhost` (a
/// database URL, a config or discovery server) and every service and
/// component has a port of its own.
fn shares_localhost(repo: &Repo, p: &ProjectProfile) -> bool {
    static LOCAL: LazyLock<Option<Regex>> = LazyLock::new(|| {
        Regex::new(
            r"(?:([a-z][a-z0-9+]*)://|@|=\s*|:\s*)(?:localhost|127\.0\.0\.1)(?::(\d{2,5}))?\b",
        )
        .ok()
    });
    let Some(re) = LOCAL.as_ref() else {
        return false;
    };
    let serving: Vec<u16> = p
        .components
        .iter()
        .filter_map(|c| c.profile.serve_port)
        .chain(p.serve_port)
        .collect();
    let deps: Vec<u16> = p
        .services
        .iter()
        .filter_map(|s| image_port(&s.image))
        .collect();
    if serving.len() + deps.len() < 2 {
        return false;
    }
    // Containers the tests start join the same namespace, so their ports
    // count too.
    let started = p
        .container_images
        .iter()
        .chain(
            p.components
                .iter()
                .flat_map(|c| &c.profile.container_images),
        )
        .filter_map(|i| image_port(i));
    let mut ports = std::collections::BTreeSet::new();
    if !serving
        .iter()
        .chain(&deps)
        .copied()
        .chain(started)
        .all(|port| ports.insert(port))
    {
        return false;
    }
    let scheme_port = |scheme: &str| -> Option<u16> {
        Some(match scheme {
            "postgresql" | "postgres" => 5432,
            "mysql" | "mariadb" => 3306,
            "sqlserver" => 1433,
            "mongodb" => 27017,
            "redis" => 6379,
            "amqp" => 5672,
            _ => return None,
        })
    };
    repo.files.iter().any(|f| {
        let name = f.rsplit('/').next().unwrap_or(f);
        let settings = (name.starts_with("application")
            && [".properties", ".yml", ".yaml"]
                .iter()
                .any(|e| name.ends_with(e)))
            || (name.starts_with("appsettings") && name.ends_with(".json"))
            || name == ".env.example"
            || name == "settings.py";
        settings
            && !f.contains("/test/")
            && re.captures_iter(&repo.read(f)).any(|c| {
                c.get(2)
                    .and_then(|m| m.as_str().parse::<u16>().ok())
                    .or_else(|| c.get(1).and_then(|m| scheme_port(m.as_str())))
                    .is_some_and(|port| ports.contains(&port))
            })
    })
}

/// The Spring Boot applications among the modules of a root Maven build
/// (the usual Spring Cloud layout), as components built and started from
/// the root: each is packaged with the modules it needs and run from its jar.
fn maven_app_modules(
    repo: &Repo,
    root_install: &[String],
    root_test: &[String],
) -> Vec<DetectedComponent> {
    static MODULE: LazyLock<Option<Regex>> =
        LazyLock::new(|| Regex::new(r"<module>\s*([^<\s]+)\s*</module>").ok());
    static PORT: LazyLock<Option<Regex>> = LazyLock::new(|| {
        Regex::new(r"(?m)server\.port\s*[:=]\s*(\d+)|^server:\s*\n\s+port:\s*(\d+)").ok()
    });
    let (Some(module_re), Some(port_re)) = (MODULE.as_ref(), PORT.as_ref()) else {
        return Vec::new();
    };
    // `sh mvnw -B -o test` gives the Maven invocation the root already uses.
    let Some(mvn) = root_test.iter().find_map(|t| t.strip_suffix(" test")) else {
        return Vec::new();
    };
    let root_pom = repo.read("pom.xml");
    let mut found: Vec<(String, Option<u16>)> = Vec::new();
    for m in module_re.captures_iter(&root_pom) {
        let path = m[1].trim_matches('/').to_owned();
        if path.contains("..")
            || !repo
                .read(&format!("{path}/pom.xml"))
                .contains("spring-boot")
        {
            continue;
        }
        let sources: Vec<String> = repo
            .files
            .iter()
            .filter(|f| {
                f.starts_with(&format!("{path}/src/main/"))
                    && (f.ends_with(".java") || f.ends_with(".kt"))
            })
            .map(|f| repo.read(f))
            .collect();
        if !sources.iter().any(|t| t.contains("@SpringBootApplication")) {
            continue;
        }
        let annotated = |a: &str| sources.iter().any(|t| t.contains(a));
        let port = [
            "application.yml",
            "application.yaml",
            "application.properties",
        ]
        .iter()
        .map(|n| repo.read(&format!("{path}/src/main/resources/{n}")))
        .find_map(|t| {
            port_re
                .captures(&t)
                .and_then(|c| c.get(1).or_else(|| c.get(2)))
                .and_then(|p| p.as_str().parse::<u16>().ok())
        })
        // Without a port of their own (it often lives in a config
        // repository), the Spring Cloud defaults the other services expect,
        // else one no other module uses: the serve command passes it.
        .or_else(|| annotated("@EnableEurekaServer").then_some(8761))
        .or_else(|| annotated("@EnableConfigServer").then_some(8888));
        found.push((path, port));
    }
    let mut used: BTreeSet<u16> = found.iter().filter_map(|(_, p)| *p).collect();
    // A gateway takes 8080 first, as it would in front of the others.
    let mut next = 8080u16;
    let gateway = |p: &str| p.contains("gateway") || p.contains("edge");
    let mut ports = BTreeMap::new();
    for (path, port) in found
        .iter()
        .filter(|(p, _)| gateway(p))
        .chain(found.iter().filter(|(p, _)| !gateway(p)))
    {
        let port = port.unwrap_or_else(|| {
            while used.contains(&next) {
                next += 1;
            }
            used.insert(next);
            next
        });
        ports.insert(path.clone(), port);
    }
    let mut out = Vec::new();
    for (path, _) in found {
        let port = ports.get(&path).copied().unwrap_or(8080);
        let up = "../".repeat(path.split('/').count());
        let up = up.trim_end_matches('/');
        let name = path.rsplit('/').next().unwrap_or(&path).to_owned();
        let profile = ProjectProfile {
            languages: vec![Language::Java],
            install_commands: root_install.iter().map(|c| format!("cd {up} && {c}")).collect(),
            build_commands: vec![format!("cd {up} && {mvn} -q package -DskipTests -pl '{path}' -am")],
            test_commands: vec![format!("cd {up} && {mvn} test -pl '{path}' -am")],
            serve_command: Some(format!(
                "java -jar \"$(ls target/*.jar | grep -v '\\.original$' | head -n 1)\" --server.port={port}"
            )),
            serve_port: Some(port),
            ..ProjectProfile::default()
        };
        out.push(DetectedComponent {
            name,
            path,
            profile: Box::new(profile),
        });
    }
    out
}

/// Images started from test code with Testcontainers, in the forms the
/// Java, Kotlin, Python, Go, .NET and Node libraries use.
fn testcontainer_images(repo: &Repo) -> Vec<String> {
    static IMAGE: LazyLock<Option<Regex>> = LazyLock::new(|| {
        Regex::new(
            r#"(?:DockerImageName\.parse|Container(?:<[^>()]*>)?|ContainerBuilder\(\)\.WithImage|GenericContainer|Image:)\s*\(?\s*"([a-z0-9][a-z0-9._/-]*(?::[A-Za-z0-9._-]+)?)""#,
        )
        .ok()
    });
    let Some(re) = IMAGE.as_ref() else {
        return Vec::new();
    };
    let mut found = std::collections::BTreeSet::new();
    for f in &repo.files {
        let lower = f.to_ascii_lowercase();
        let code = [".java", ".kt", ".py", ".go", ".cs", ".ts", ".js"]
            .iter()
            .any(|e| lower.ends_with(e));
        if !code || !lower.contains("test") {
            continue;
        }
        let text = repo.read(f);
        if !text.contains("estcontainers") {
            continue;
        }
        for c in re.captures_iter(&text) {
            if let Some(m) = c.get(1) {
                let image = m.as_str();
                let repo_part = match image.rsplit_once(':') {
                    Some((r, t)) if !t.contains('/') => r,
                    _ => image,
                };
                found.insert(repo_part.to_owned());
            }
        }
    }
    found.into_iter().collect()
}

/// Spring Boot's Docker Compose support starts the Compose file itself,
/// which the sandbox cannot do; AttestMR starts those services instead.
fn test_env(repo: &Repo) -> BTreeMap<String, String> {
    let mut env = BTreeMap::new();
    if repo
        .find_in(
            &["pom.xml", "build.gradle", "build.gradle.kts"],
            "spring-boot-docker-compose",
        )
        .is_some()
    {
        env.insert("SPRING_DOCKER_COMPOSE_ENABLED".into(), "false".into());
    }
    env
}
