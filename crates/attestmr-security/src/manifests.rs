//! Dependencies declared in manifests, and what a change added or altered.

use std::collections::BTreeMap;
use std::sync::LazyLock;

use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Ecosystem {
    Pypi,
    Npm,
    Crates,
    /// Go modules (proxy.golang.org).
    Go,
    /// Maven Central, for Maven and Gradle. Names are `group:artifact`.
    Maven,
    /// Packagist, for Composer. Names are `vendor/package`.
    Packagist,
    Nuget,
    /// pub.dev, for Dart and Flutter.
    Pub,
    Rubygems,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Dependency {
    pub ecosystem: Ecosystem,
    pub name: String,
    /// Version requirement as written.
    pub spec: String,
    pub file: String,
}

static POM_DEP: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"(?s)<dependency>(.*?)</dependency>").ok());
static XML_TAG: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"<(groupId|artifactId|version)>\s*([^<]*?)\s*</").ok());
static GRADLE_DEP: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(r#"\b(?:implementation|api|compileOnly|runtimeOnly|testImplementation|testRuntimeOnly|testCompileOnly|androidTestImplementation|debugImplementation|kapt|ksp|annotationProcessor|classpath)\s*\(?\s*["']([A-Za-z0-9._-]+):([A-Za-z0-9._-]+)(?::([^"'\s]*))?["']"#).ok()
});
static NUGET_REF: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(r#"<Package(?:Reference|Version)\s+[^>]*?Include\s*=\s*"([^"]+)"[^>]*?>"#).ok()
});
static XML_VERSION_ATTR: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r#"Version\s*=\s*"([^"]*)""#).ok());
static GEM: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(r#"^\s*gem\s+["']([A-Za-z0-9._-]+)["'](?:\s*,\s*["']([^"']*)["'])?(.*)$"#).ok()
});

static PEP508_NAME: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"^\s*([A-Za-z0-9][A-Za-z0-9._-]*)\s*(\[[^\]]*\])?\s*(.*)$").ok());

fn pep508(line: &str) -> Option<(String, String)> {
    let c = PEP508_NAME.as_ref()?.captures(line)?;
    Some((
        c[1].to_owned(),
        c[3].split(';').next().unwrap_or("").trim().to_owned(),
    ))
}

/// Dependencies declared in one file, keyed by name. Unknown file types give none.
pub fn parse(path: &str, content: &str) -> BTreeMap<String, Dependency> {
    let name = path.rsplit('/').next().unwrap_or(path);
    let mut out = BTreeMap::new();
    let mut add = |eco: Ecosystem, n: &str, spec: String| {
        out.insert(
            n.to_owned(),
            Dependency {
                ecosystem: eco,
                name: n.to_owned(),
                spec,
                file: path.to_owned(),
            },
        );
    };
    match name {
        n if n.ends_with(".txt") && n.contains("requirements") => {
            for line in content.lines() {
                let l = line.split('#').next().unwrap_or("").trim();
                // Options, includes, editable installs and URLs are not registry packages.
                if l.is_empty() || l.starts_with('-') || l.contains("://") {
                    continue;
                }
                if let Some((n, spec)) = pep508(l) {
                    add(Ecosystem::Pypi, &n, spec);
                }
            }
        }
        "pyproject.toml" => {
            let Ok(doc) = content.parse::<toml::Table>() else {
                return out;
            };
            let project = doc.get("project");
            let lists = project
                .and_then(|p| p.get("dependencies"))
                .and_then(|d| d.as_array())
                .into_iter()
                .flatten()
                .chain(
                    project
                        .and_then(|p| p.get("optional-dependencies"))
                        .and_then(|o| o.as_table())
                        .into_iter()
                        .flat_map(|t| t.values())
                        .filter_map(|v| v.as_array())
                        .flatten(),
                );
            for item in lists {
                if let Some((n, spec)) = item.as_str().and_then(pep508) {
                    add(Ecosystem::Pypi, &n, spec);
                }
            }
            let poetry = doc.get("tool").and_then(|t| t.get("poetry"));
            let mut tables: Vec<&toml::Table> = poetry
                .and_then(|p| p.get("dependencies"))
                .and_then(|d| d.as_table())
                .into_iter()
                .collect();
            if let Some(groups) = poetry
                .and_then(|p| p.get("group"))
                .and_then(|g| g.as_table())
            {
                tables.extend(
                    groups
                        .values()
                        .filter_map(|g| g.get("dependencies"))
                        .filter_map(|d| d.as_table()),
                );
            }
            for t in tables {
                for (n, v) in t {
                    if n == "python" || v.get("path").is_some() || v.get("git").is_some() {
                        continue;
                    }
                    let spec = v
                        .as_str()
                        .map(String::from)
                        .or_else(|| v.get("version").and_then(|x| x.as_str()).map(String::from))
                        .unwrap_or_default();
                    add(Ecosystem::Pypi, n, spec);
                }
            }
        }
        "package.json" => {
            let Ok(v) = serde_json::from_str::<Value>(content) else {
                return out;
            };
            for section in [
                "dependencies",
                "devDependencies",
                "optionalDependencies",
                "peerDependencies",
            ] {
                for (n, spec) in v
                    .get(section)
                    .and_then(Value::as_object)
                    .into_iter()
                    .flatten()
                {
                    let spec = spec.as_str().unwrap_or("").to_owned();
                    // Local, git and URL dependencies are not registry packages.
                    if ["file:", "link:", "git", "http:", "https:", "workspace:"]
                        .iter()
                        .any(|p| spec.starts_with(p))
                    {
                        continue;
                    }
                    add(Ecosystem::Npm, n, spec);
                }
            }
        }
        "Cargo.toml" => {
            let Ok(doc) = content.parse::<toml::Table>() else {
                return out;
            };
            let mut tables: Vec<&toml::Table> = Vec::new();
            let sections = ["dependencies", "dev-dependencies", "build-dependencies"];
            for s in sections {
                tables.extend(doc.get(s).and_then(|d| d.as_table()));
            }
            if let Some(targets) = doc.get("target").and_then(|t| t.as_table()) {
                for t in targets.values() {
                    for s in sections {
                        tables.extend(t.get(s).and_then(|d| d.as_table()));
                    }
                }
            }
            for t in tables {
                for (key, v) in t {
                    let local = v.get("path").is_some()
                        || v.get("git").is_some()
                        || v.get("workspace").is_some();
                    if local {
                        continue;
                    }
                    let n = v.get("package").and_then(|p| p.as_str()).unwrap_or(key);
                    let spec = v
                        .as_str()
                        .map(String::from)
                        .or_else(|| v.get("version").and_then(|x| x.as_str()).map(String::from))
                        .unwrap_or_default();
                    add(Ecosystem::Crates, n, spec);
                }
            }
        }
        "go.mod" => {
            let mut in_block = false;
            for line in content.lines() {
                let l = line.trim();
                if l.starts_with("require (") {
                    in_block = true;
                    continue;
                }
                if in_block && l == ")" {
                    in_block = false;
                    continue;
                }
                let entry = if in_block {
                    Some(l)
                } else {
                    l.strip_prefix("require ")
                };
                // Indirect requirements are pulled in by others, not chosen here.
                let Some(entry) = entry.filter(|e| !e.contains("// indirect")) else {
                    continue;
                };
                let mut parts = entry.split_whitespace();
                if let (Some(module), Some(version)) = (parts.next(), parts.next()) {
                    add(Ecosystem::Go, module, version.to_owned());
                }
            }
        }
        "pom.xml" => {
            let (Some(dep), Some(tag)) = (POM_DEP.as_ref(), XML_TAG.as_ref()) else {
                return out;
            };
            for block in dep.captures_iter(content) {
                let mut fields: BTreeMap<String, String> = BTreeMap::new();
                for c in tag.captures_iter(&block[1]) {
                    fields.insert(c[1].to_owned(), c[2].to_owned());
                }
                let (Some(g), Some(a)) = (fields.get("groupId"), fields.get("artifactId")) else {
                    continue;
                };
                // Property references resolve elsewhere; the coordinates are not literal.
                if g.contains("${") || a.contains("${") {
                    continue;
                }
                add(
                    Ecosystem::Maven,
                    &format!("{g}:{a}"),
                    fields.get("version").cloned().unwrap_or_default(),
                );
            }
        }
        "build.gradle" | "build.gradle.kts" => {
            let Some(re) = GRADLE_DEP.as_ref() else {
                return out;
            };
            for c in re.captures_iter(content) {
                let spec = c.get(3).map(|m| m.as_str().to_owned()).unwrap_or_default();
                add(Ecosystem::Maven, &format!("{}:{}", &c[1], &c[2]), spec);
            }
        }
        "composer.json" => {
            let Ok(v) = serde_json::from_str::<Value>(content) else {
                return out;
            };
            for section in ["require", "require-dev"] {
                for (n, spec) in v
                    .get(section)
                    .and_then(Value::as_object)
                    .into_iter()
                    .flatten()
                {
                    // The PHP runtime and its extensions are not packages.
                    if n == "php"
                        || n.starts_with("ext-")
                        || n.starts_with("lib-")
                        || !n.contains('/')
                    {
                        continue;
                    }
                    add(
                        Ecosystem::Packagist,
                        n,
                        spec.as_str().unwrap_or("").to_owned(),
                    );
                }
            }
        }
        n if n.ends_with(".csproj")
            || n.ends_with(".fsproj")
            || n == "Directory.Packages.props"
            || n == "packages.config" =>
        {
            let Some(re) = NUGET_REF.as_ref() else {
                return out;
            };
            for c in re.captures_iter(content) {
                let spec = XML_VERSION_ATTR
                    .as_ref()
                    .and_then(|v| v.captures(&c[0]))
                    .map(|v| v[1].to_owned())
                    .unwrap_or_default();
                add(Ecosystem::Nuget, &c[1], spec);
            }
        }
        "pubspec.yaml" => {
            let mut section = false;
            let mut pending: Option<(String, String)> = None;
            let flush = |p: &mut Option<(String, String)>,
                         add: &mut dyn FnMut(Ecosystem, &str, String)| {
                if let Some((n, spec)) = p.take() {
                    add(Ecosystem::Pub, &n, spec);
                }
            };
            for line in content.lines() {
                if line.trim().is_empty() || line.trim_start().starts_with('#') {
                    continue;
                }
                let indent = line.len() - line.trim_start().len();
                let t = line.trim();
                if indent == 0 {
                    flush(&mut pending, &mut add);
                    section = matches!(
                        t,
                        "dependencies:" | "dev_dependencies:" | "dependency_overrides:"
                    );
                    continue;
                }
                if !section {
                    continue;
                }
                if indent == 2 {
                    flush(&mut pending, &mut add);
                    if let Some((n, rest)) = t.split_once(':') {
                        pending = Some((
                            n.trim().to_owned(),
                            rest.trim().trim_matches(['"', '\'']).to_owned(),
                        ));
                    }
                } else if ["sdk:", "path:", "git:", "url:"]
                    .iter()
                    .any(|k| t.starts_with(k))
                {
                    // SDK, path and git dependencies are not on pub.dev.
                    pending = None;
                }
            }
            flush(&mut pending, &mut add);
        }
        "Gemfile" => {
            let Some(re) = GEM.as_ref() else { return out };
            for line in content.lines() {
                if let Some(c) = re.captures(line) {
                    let rest = c.get(3).map_or("", |m| m.as_str());
                    if ["path:", "git:", "github:", ":path", ":git"]
                        .iter()
                        .any(|k| rest.contains(k))
                    {
                        continue;
                    }
                    add(
                        Ecosystem::Rubygems,
                        &c[1],
                        c.get(2).map(|m| m.as_str().to_owned()).unwrap_or_default(),
                    );
                }
            }
        }
        _ => {}
    }
    out
}

pub fn is_manifest(path: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or(path);
    (name.ends_with(".txt") && name.contains("requirements"))
        || name.ends_with(".csproj")
        || name.ends_with(".fsproj")
        || matches!(
            name,
            "pyproject.toml"
                | "package.json"
                | "Cargo.toml"
                | "go.mod"
                | "pom.xml"
                | "build.gradle"
                | "build.gradle.kts"
                | "composer.json"
                | "Directory.Packages.props"
                | "packages.config"
                | "pubspec.yaml"
                | "Gemfile"
        )
}

/// Dependencies new in head or with a different version requirement.
pub fn changed(base: Option<&str>, head: &str, path: &str) -> Vec<Dependency> {
    let before = base.map(|b| parse(path, b)).unwrap_or_default();
    parse(path, head)
        .into_values()
        .filter(|d| before.get(&d.name).is_none_or(|b| b.spec != d.spec))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_manifest_format() {
        let req = parse("requirements.txt", "requests==2.31.0  # http\n-r base.txt\nDjango[argon2]>=4.2; python_version>'3.8'\ngit+https://x/y.git\n");
        assert_eq!(req["requests"].spec, "==2.31.0");
        assert_eq!(req["Django"].spec, ">=4.2");
        assert_eq!(req.len(), 2);
        let py = parse("pyproject.toml", "[project]\ndependencies = [\"httpx>=0.27\"]\n[project.optional-dependencies]\ndev = [\"pytest\"]\n[tool.poetry.dependencies]\npython = \"^3.12\"\nrich = \"^13\"\nlocal = { path = \"../x\" }\n");
        assert_eq!(
            py.keys().collect::<Vec<_>>(),
            vec!["httpx", "pytest", "rich"]
        );
        let js = parse(
            "package.json",
            r#"{"dependencies": {"express": "^4.19.0", "mine": "file:../mine"}, "devDependencies": {"@types/node": "^22"}}"#,
        );
        assert_eq!(
            js.keys().collect::<Vec<_>>(),
            vec!["@types/node", "express"]
        );
        let rs = parse("Cargo.toml", "[dependencies]\nserde = \"1\"\nfoo = { path = \"foo\" }\nrenamed = { package = \"tokio\", version = \"1\" }\n[target.'cfg(unix)'.dependencies]\nlibc = \"0.2\"\n");
        assert_eq!(
            rs.keys().collect::<Vec<_>>(),
            vec!["libc", "serde", "tokio"]
        );
    }

    #[test]
    fn other_ecosystems() {
        let go = parse("go.mod", "module x\n\ngo 1.22\n\nrequire github.com/gin-gonic/gin v1.10.0\n\nrequire (\n\tgithub.com/google/uuid v1.6.0\n\tgolang.org/x/net v0.30.0 // indirect\n)\n");
        assert_eq!(
            go.keys().collect::<Vec<_>>(),
            vec!["github.com/gin-gonic/gin", "github.com/google/uuid"]
        );
        let pom = parse("pom.xml", "<dependencies><dependency><groupId>org.springframework.boot</groupId><artifactId>spring-boot-starter-web</artifactId></dependency><dependency><groupId>${project.groupId}</groupId><artifactId>core</artifactId></dependency><dependency><groupId>com.h2database</groupId><artifactId>h2</artifactId><version>2.3.232</version></dependency></dependencies>");
        assert_eq!(
            pom.keys().collect::<Vec<_>>(),
            vec![
                "com.h2database:h2",
                "org.springframework.boot:spring-boot-starter-web"
            ]
        );
        assert_eq!(pom["com.h2database:h2"].spec, "2.3.232");
        let gradle = parse("app/build.gradle.kts", "dependencies {\n  implementation(\"io.ktor:ktor-server-core:2.3.12\")\n  testImplementation 'junit:junit:4.13.2'\n  implementation(project(\":core\"))\n}\n");
        assert_eq!(
            gradle.keys().collect::<Vec<_>>(),
            vec!["io.ktor:ktor-server-core", "junit:junit"]
        );
        let composer = parse(
            "composer.json",
            r#"{"require": {"php": "^8.2", "ext-json": "*", "laravel/framework": "^11.0"}, "require-dev": {"phpunit/phpunit": "^11"}}"#,
        );
        assert_eq!(
            composer.keys().collect::<Vec<_>>(),
            vec!["laravel/framework", "phpunit/phpunit"]
        );
        let csproj = parse(
            "Api/Api.csproj",
            r#"<ItemGroup><PackageReference Include="Serilog" Version="4.1.0" /><PackageReference Version="8.0.0" Include="Microsoft.EntityFrameworkCore" /></ItemGroup>"#,
        );
        assert_eq!(
            csproj.keys().collect::<Vec<_>>(),
            vec!["Microsoft.EntityFrameworkCore", "Serilog"]
        );
        assert_eq!(csproj["Microsoft.EntityFrameworkCore"].spec, "8.0.0");
        let pubspec = parse("pubspec.yaml", "name: app\ndependencies:\n  flutter:\n    sdk: flutter\n  http: ^1.2.0\n  local_pkg:\n    path: ../local\ndev_dependencies:\n  mocktail: ^1.0.4\n");
        assert_eq!(pubspec.keys().collect::<Vec<_>>(), vec!["http", "mocktail"]);
        let gems = parse("Gemfile", "source \"https://rubygems.org\"\ngem \"rails\", \"~> 7.1\"\ngem 'pg'\ngem 'internal', path: '../internal'\n");
        assert_eq!(gems.keys().collect::<Vec<_>>(), vec!["pg", "rails"]);
        assert!(is_manifest("Api/Api.csproj") && is_manifest("go.mod") && !is_manifest("main.go"));
    }

    #[test]
    fn only_added_or_changed() {
        let d = changed(
            Some("requests==2.31.0\nflask==3.0\n"),
            "requests==2.32.0\nflask==3.0\nreqeusts==1.0\n",
            "requirements.txt",
        );
        let names: Vec<&str> = d.iter().map(|d| d.name.as_str()).collect();
        assert_eq!(names, vec!["reqeusts", "requests"]);
    }
}
