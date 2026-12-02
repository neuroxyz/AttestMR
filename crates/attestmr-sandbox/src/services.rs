//! The services a project's tests need, from `[project] services` and a
//! Compose file, as specs the sandbox can start.

use std::collections::BTreeMap;

use attestmr_core::config::{ProjectConfig, ServiceConfig};
use serde_json::Value;

use crate::spec::{ServiceKind, ServiceSpec};

/// A readiness check for images whose tools are known.
pub fn default_ready(image: &str, env: &BTreeMap<String, String>) -> Option<String> {
    let name = image.rsplit('/').next().unwrap_or(image);
    let base = name.split([':', '@']).next().unwrap_or(name);
    Some(match base {
        "postgres" | "postgis" => format!(
            "pg_isready -h 127.0.0.1 -U {}",
            env.get("POSTGRES_USER").map(String::as_str).unwrap_or("postgres")
        ),
        "mysql" | "mariadb" | "percona" => {
            "mysqladmin ping -h 127.0.0.1 --silent 2>/dev/null || mariadb-admin ping -h 127.0.0.1 --silent".into()
        }
        "redis" | "valkey" | "redis-stack-server" => "redis-cli ping | grep -q PONG".into(),
        "mongo" | "mongodb" => "mongosh --quiet --eval 1 >/dev/null 2>&1 || mongo --quiet --eval 1".into(),
        "rabbitmq" => "rabbitmq-diagnostics -q ping".into(),
        "elasticsearch" | "opensearch" => "curl -fs http://127.0.0.1:9200 >/dev/null".into(),
        _ => return None,
    })
}

/// `${VAR:-default}` becomes the default, `${VAR}` and `$VAR` become
/// empty: the check has no host environment to read from.
fn interpolate(s: &str) -> String {
    let mut out = String::new();
    let mut rest = s;
    while let Some(i) = rest.find('$') {
        out.push_str(&rest[..i]);
        let after = &rest[i + 1..];
        if let Some(body) = after.strip_prefix('{') {
            let Some(end) = body.find('}') else {
                out.push_str(&rest[i..]);
                return out;
            };
            let inner = &body[..end];
            if let Some((_, d)) = inner.split_once(":-").or_else(|| inner.split_once('-')) {
                out.push_str(d);
            }
            rest = &body[end + 1..];
        } else if let Some(stripped) = after.strip_prefix('$') {
            out.push('$');
            rest = stripped;
        } else {
            let len = after
                .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
                .unwrap_or(after.len());
            rest = &after[len..];
        }
    }
    out.push_str(rest);
    out
}

fn command_list(v: &Value) -> Vec<String> {
    match v {
        Value::String(s) => vec!["sh".into(), "-c".into(), interpolate(s)],
        Value::Array(a) => a
            .iter()
            .filter_map(|x| x.as_str().map(interpolate))
            .collect(),
        _ => Vec::new(),
    }
}

/// Services with an `image` in a Compose file. Entries built from the
/// repository are the application, not a dependency, and are left out.
pub fn from_compose(text: &str) -> Result<Vec<ServiceConfig>, String> {
    let doc: Value = serde_norway::from_str(text).map_err(|e| format!("compose file: {e}"))?;
    let mut out = Vec::new();
    for (name, svc) in doc["services"].as_object().into_iter().flatten() {
        let Some(image) = svc["image"].as_str() else {
            continue;
        };
        if svc.get("build").is_some() {
            continue;
        }
        let mut env = BTreeMap::new();
        match &svc["environment"] {
            Value::Object(m) => {
                for (k, v) in m {
                    let v = match v {
                        Value::String(s) => interpolate(s),
                        Value::Null => continue,
                        other => other.to_string(),
                    };
                    env.insert(k.clone(), v);
                }
            }
            Value::Array(a) => {
                for kv in a.iter().filter_map(Value::as_str) {
                    if let Some((k, v)) = kv.split_once('=') {
                        env.insert(k.to_owned(), interpolate(v));
                    }
                }
            }
            _ => {}
        }
        let ready = match &svc["healthcheck"]["test"] {
            Value::Array(a) => {
                let parts: Vec<String> = a
                    .iter()
                    .filter_map(|x| x.as_str().map(interpolate))
                    .collect();
                match parts.first().map(String::as_str) {
                    Some("CMD-SHELL") => parts.get(1).cloned(),
                    Some("CMD") => Some(
                        parts[1..]
                            .iter()
                            .map(|p| shell_quote(p))
                            .collect::<Vec<_>>()
                            .join(" "),
                    ),
                    _ => None,
                }
            }
            Value::String(s) => Some(interpolate(s)),
            _ => None,
        };
        out.push(ServiceConfig {
            name: name.clone(),
            image: interpolate(image),
            env,
            command: command_list(&svc["command"]),
            ready,
        });
    }
    Ok(out)
}

fn shell_quote(s: &str) -> String {
    if s.chars()
        .all(|c| c.is_ascii_alphanumeric() || "-_./:=@".contains(c))
    {
        s.to_owned()
    } else {
        format!("'{}'", s.replace('\'', "'\\''"))
    }
}

/// Every service of the project: configured ones first, then Compose ones
/// that are not configured under the same name.
pub fn resolve(project: &ProjectConfig, compose: Option<&str>) -> Result<Vec<ServiceSpec>, String> {
    let mut all: Vec<ServiceConfig> = project.services.clone();
    if let Some(text) = compose {
        for s in from_compose(text)? {
            if !all.iter().any(|c| c.name == s.name) {
                all.push(s);
            }
        }
    }
    Ok(all
        .into_iter()
        .map(|c| ServiceSpec {
            ready: c.ready.clone().or_else(|| default_ready(&c.image, &c.env)),
            image: c.image,
            command: c.command,
            env: c.env,
            alias: c.name,
            user: None,
            kind: ServiceKind::Dependency,
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    const COMPOSE: &str = r#"
services:
  api:
    build: .
    image: shop/api:dev
    depends_on: [db]
  db:
    image: postgres:${PG_VERSION:-16}-alpine
    environment:
      POSTGRES_USER: shop
      POSTGRES_PASSWORD: ${DB_PASSWORD:-secret}
    healthcheck:
      test: ["CMD-SHELL", "pg_isready -U shop"]
  cache:
    image: redis:7
    command: redis-server --save ""
  queue:
    image: rabbitmq:3-management
    environment:
      - RABBITMQ_DEFAULT_USER=guest
"#;

    #[test]
    fn compose_services_become_dependencies() {
        let s = from_compose(COMPOSE).unwrap();
        let names: Vec<&str> = s.iter().map(|x| x.name.as_str()).collect();
        assert_eq!(
            names,
            ["cache", "db", "queue"],
            "the built application is left out"
        );
        let db = s.iter().find(|x| x.name == "db").unwrap();
        assert_eq!(db.image, "postgres:16-alpine");
        assert_eq!(db.env["POSTGRES_PASSWORD"], "secret");
        assert_eq!(db.ready.as_deref(), Some("pg_isready -U shop"));
        let cache = s.iter().find(|x| x.name == "cache").unwrap();
        assert_eq!(cache.command, ["sh", "-c", "redis-server --save \"\""]);
        assert_eq!(
            s.iter().find(|x| x.name == "queue").unwrap().env["RABBITMQ_DEFAULT_USER"],
            "guest"
        );
    }

    #[test]
    fn configured_services_win_and_known_images_get_a_readiness_check() {
        let project = ProjectConfig {
            services: vec![ServiceConfig {
                name: "db".into(),
                image: "postgres:17".into(),
                env: BTreeMap::new(),
                command: vec![],
                ready: None,
            }],
            ..ProjectConfig::default()
        };
        let specs = resolve(&project, Some(COMPOSE)).unwrap();
        let db = specs.iter().find(|s| s.alias == "db").unwrap();
        assert_eq!(db.image, "postgres:17", "configuration overrides Compose");
        assert_eq!(
            db.ready.as_deref(),
            Some("pg_isready -h 127.0.0.1 -U postgres")
        );
        assert_eq!(
            specs
                .iter()
                .find(|s| s.alias == "cache")
                .unwrap()
                .ready
                .as_deref(),
            Some("redis-cli ping | grep -q PONG")
        );
        assert!(specs.iter().all(|s| s.kind == ServiceKind::Dependency));
    }
}
