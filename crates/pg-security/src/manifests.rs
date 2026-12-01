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
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Dependency {
    pub ecosystem: Ecosystem,
    pub name: String,
    /// Version requirement as written.
    pub spec: String,
    pub file: String,
}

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
        _ => {}
    }
    out
}

pub fn is_manifest(path: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or(path);
    (name.ends_with(".txt") && name.contains("requirements"))
        || matches!(name, "pyproject.toml" | "package.json" | "Cargo.toml")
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
