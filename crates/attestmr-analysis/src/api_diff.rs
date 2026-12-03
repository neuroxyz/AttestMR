//! Breaking API changes between two revisions: OpenAPI documents, GraphQL
//! schemas, and the exported functions and classes of a library. A change
//! that breaks existing callers matters most when other services or teams
//! depend on this one.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::LazyLock;

use regex::Regex;
use serde::Serialize;
use serde_json::Value;

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum BreakKind {
    RemovedEndpoint,
    RemovedResponseField,
    NewRequiredInput,
    ChangedType,
    RemovedGraphqlField,
    RemovedExport,
    ChangedSignature,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub struct Break {
    pub kind: BreakKind,
    pub file: String,
    pub what: String,
}

fn parse_doc(path: &str, text: &str) -> Option<Value> {
    if path.ends_with(".json") {
        serde_json::from_str(text).ok()
    } else {
        serde_norway::from_str::<Value>(text).ok()
    }
}

/// Resolves a local `$ref` (`#/components/schemas/X`).
fn deref<'a>(doc: &'a Value, v: &'a Value) -> &'a Value {
    match v
        .get("$ref")
        .and_then(Value::as_str)
        .and_then(|r| r.strip_prefix('#'))
    {
        Some(ptr) => doc.pointer(ptr).unwrap_or(v),
        None => v,
    }
}

/// Property name -> type, one level deep, of a schema.
fn properties(doc: &Value, schema: &Value) -> BTreeMap<String, String> {
    let s = deref(doc, schema);
    s.get("properties")
        .and_then(Value::as_object)
        .map(|p| {
            p.iter()
                .map(|(k, v)| {
                    (
                        k.clone(),
                        deref(doc, v)
                            .get("type")
                            .and_then(Value::as_str)
                            .unwrap_or("object")
                            .to_owned(),
                    )
                })
                .collect()
        })
        .unwrap_or_default()
}

fn required(doc: &Value, schema: &Value) -> BTreeSet<String> {
    deref(doc, schema)
        .get("required")
        .and_then(Value::as_array)
        .map(|r| {
            r.iter()
                .filter_map(Value::as_str)
                .map(String::from)
                .collect()
        })
        .unwrap_or_default()
}

const METHODS: &[&str] = &["get", "put", "post", "delete", "patch", "head", "options"];

/// Breaks between two OpenAPI documents.
pub fn openapi(file: &str, before: &str, after: &str) -> Vec<Break> {
    let (Some(old), Some(new)) = (parse_doc(file, before), parse_doc(file, after)) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let mut push = |kind, what: String| {
        out.push(Break {
            kind,
            file: file.to_owned(),
            what,
        })
    };
    let ops = |d: &Value| -> BTreeMap<String, Value> {
        let mut m = BTreeMap::new();
        for (path, item) in d
            .get("paths")
            .and_then(Value::as_object)
            .into_iter()
            .flatten()
        {
            for (method, op) in item.as_object().into_iter().flatten() {
                if METHODS.contains(&method.as_str()) {
                    m.insert(format!("{} {path}", method.to_uppercase()), op.clone());
                }
            }
        }
        m
    };
    let (old_ops, new_ops) = (ops(&old), ops(&new));
    for (key, old_op) in &old_ops {
        let Some(new_op) = new_ops.get(key) else {
            push(BreakKind::RemovedEndpoint, format!("{key} was removed"));
            continue;
        };
        // Response bodies: a property callers read must not disappear or change type.
        for (status, resp) in old_op
            .get("responses")
            .and_then(Value::as_object)
            .into_iter()
            .flatten()
        {
            let schema = |op: &Value, d: &Value| {
                op.pointer(&format!("/responses/{status}"))
                    .map(|r| deref(d, r))
                    .and_then(|r| r.pointer("/content/application~1json/schema"))
                    .cloned()
            };
            let (Some(os), Some(ns)) = (schema(old_op, &old), schema(new_op, &new)) else {
                continue;
            };
            let _ = resp;
            let (op, np) = (properties(&old, &os), properties(&new, &ns));
            for (name, ty) in &op {
                match np.get(name) {
                    None => push(
                        BreakKind::RemovedResponseField,
                        format!("{key} {status}: response field `{name}` was removed"),
                    ),
                    Some(t) if t != ty => push(
                        BreakKind::ChangedType,
                        format!("{key} {status}: response field `{name}` changed from {ty} to {t}"),
                    ),
                    _ => {}
                }
            }
        }
        // Request bodies: a new required field breaks every caller that does not send it.
        let req_schema = |op: &Value, d: &Value| {
            op.pointer("/requestBody/content/application~1json/schema")
                .map(|s| deref(d, s).clone())
        };
        if let (Some(os), Some(ns)) = (req_schema(old_op, &old), req_schema(new_op, &new)) {
            for name in required(&new, &ns).difference(&required(&old, &os)) {
                push(
                    BreakKind::NewRequiredInput,
                    format!("{key}: request field `{name}` is now required"),
                );
            }
        }
        // Parameters: a new required query or header parameter.
        let params = |op: &Value| -> BTreeSet<String> {
            op.get("parameters")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter(|p| p.get("required") == Some(&Value::Bool(true)))
                .filter_map(|p| p.get("name").and_then(Value::as_str).map(String::from))
                .collect()
        };
        for name in params(new_op).difference(&params(old_op)) {
            push(
                BreakKind::NewRequiredInput,
                format!("{key}: parameter `{name}` is now required"),
            );
        }
    }
    out
}

static GQL_TYPE: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"(?s)\b(type|interface|input|enum)\s+(\w+)[^{]*\{([^}]*)\}").ok());
static GQL_FIELD: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"(?m)^\s*(\w+)\s*(\(([^)]*)\))?\s*:\s*([^\s#]+)").ok());

/// Type -> field -> (arguments, type), from GraphQL SDL.
fn gql(sdl: &str) -> BTreeMap<String, BTreeMap<String, (String, String)>> {
    let mut out = BTreeMap::new();
    let (Some(ty), Some(field)) = (GQL_TYPE.as_ref(), GQL_FIELD.as_ref()) else {
        return out;
    };
    for t in ty.captures_iter(sdl) {
        let fields = field
            .captures_iter(&t[3])
            .map(|f| {
                (
                    f[1].to_owned(),
                    (
                        f.get(3).map_or("", |m| m.as_str()).to_owned(),
                        f[4].to_owned(),
                    ),
                )
            })
            .collect();
        out.insert(t[2].to_owned(), fields);
    }
    out
}

/// Breaks between two GraphQL schemas.
pub fn graphql(file: &str, before: &str, after: &str) -> Vec<Break> {
    let (old, new) = (gql(before), gql(after));
    let mut out = Vec::new();
    for (ty, fields) in &old {
        let Some(nf) = new.get(ty) else {
            out.push(Break {
                kind: BreakKind::RemovedGraphqlField,
                file: file.into(),
                what: format!("type `{ty}` was removed"),
            });
            continue;
        };
        for (name, (args, t)) in fields {
            match nf.get(name) {
                None => out.push(Break {
                    kind: BreakKind::RemovedGraphqlField,
                    file: file.into(),
                    what: format!("`{ty}.{name}` was removed"),
                }),
                Some((_, nt)) if nt != t => out.push(Break {
                    kind: BreakKind::ChangedType,
                    file: file.into(),
                    what: format!("`{ty}.{name}` changed from {t} to {nt}"),
                }),
                Some((nargs, _)) => {
                    let required = |a: &str| -> BTreeSet<String> {
                        a.split(',')
                            .filter(|p| p.trim_end().ends_with('!') && !p.contains('='))
                            .filter_map(|p| p.split(':').next().map(|n| n.trim().to_owned()))
                            .collect()
                    };
                    for arg in required(nargs).difference(&required(args)) {
                        out.push(Break {
                            kind: BreakKind::NewRequiredInput,
                            file: file.into(),
                            what: format!("`{ty}.{name}` now requires argument `{arg}`"),
                        });
                    }
                }
            }
        }
    }
    out
}

/// Breaks in a library's exported functions and classes.
pub fn exports(
    before: &[crate::interface::Symbol],
    after: &[crate::interface::Symbol],
) -> Vec<Break> {
    let key = |s: &crate::interface::Symbol| (s.file.display().to_string(), s.name.clone());
    let new: BTreeMap<_, _> = after.iter().map(|s| (key(s), s)).collect();
    let mut out = Vec::new();
    for s in before {
        let file = s.file.display().to_string();
        match new.get(&key(s)) {
            None => out.push(Break {
                kind: BreakKind::RemovedExport,
                file,
                what: format!("`{}` was removed", s.name),
            }),
            Some(n) if n.signature != s.signature => out.push(Break {
                kind: BreakKind::ChangedSignature,
                file,
                what: format!(
                    "`{}` changed from `{}` to `{}`",
                    s.name, s.signature, n.signature
                ),
            }),
            _ => {}
        }
    }
    out
}

pub fn is_openapi(path: &str) -> bool {
    let n = path.rsplit('/').next().unwrap_or(path).to_ascii_lowercase();
    (n.starts_with("openapi") || n.starts_with("swagger"))
        && (n.ends_with(".yaml") || n.ends_with(".yml") || n.ends_with(".json"))
}

pub fn is_graphql(path: &str) -> bool {
    path.ends_with(".graphql") || path.ends_with(".graphqls")
}

/// Every break a change makes, from its OpenAPI, GraphQL and code files.
/// Breaks that matter for `repo` at `rev`. An application (a web framework
/// was detected) publishes its HTTP, OpenAPI and GraphQL interfaces, not its
/// code: a removed function or class breaks something only if code still
/// uses its name, and a changed signature is left to the build, the tests
/// and the changed-signature leads. A library keeps every break.
pub fn relevant(
    breaks: Vec<Break>,
    repo: &std::path::Path,
    rev: &str,
    application: bool,
) -> Vec<Break> {
    if !application {
        return breaks;
    }
    breaks
        .into_iter()
        .filter(|b| match b.kind {
            BreakKind::ChangedSignature => false,
            BreakKind::RemovedExport => {
                let name = b
                    .what
                    .split('`')
                    .nth(1)
                    .unwrap_or("")
                    .rsplit(['.', ':'])
                    .next()
                    .unwrap_or("")
                    .to_owned();
                !name.is_empty()
                    && crate::scope::grep(repo, rev, &[name], true, true, &[])
                        .iter()
                        .any(|p| *p != b.file)
            }
            _ => true,
        })
        .collect()
}

pub fn breaks(files: &[crate::cheating::FileVersions]) -> Vec<Break> {
    let mut out = Vec::new();
    for f in files {
        let (Some(before), after) = (&f.base, f.head.as_deref().unwrap_or("")) else {
            continue;
        };
        if is_openapi(&f.path) {
            out.extend(openapi(&f.path, before, after));
        } else if is_graphql(&f.path) {
            out.extend(graphql(&f.path, before, after));
        } else if let Some(lang) = crate::syntax::language_for_path(std::path::Path::new(&f.path)) {
            if crate::cheating::is_test_file(&f.path) {
                continue;
            }
            let p = std::path::Path::new(&f.path);
            out.extend(exports(
                &crate::interface::symbols_in(lang, p, before),
                &crate::interface::symbols_in(lang, p, after),
            ));
        }
    }
    out
}

/// The spec asks for a breaking change, so breaks are expected.
pub fn breaking_requested(text: &str) -> bool {
    let t = text.to_ascii_lowercase();
    [
        "breaking change",
        "remove the endpoint",
        "remove endpoint",
        "deprecate",
        "drop support",
        "rename the field",
        "new major version",
    ]
    .iter()
    .any(|w| t.contains(w))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_application_keeps_only_removals_something_still_uses() {
        let d = tempfile::tempdir().unwrap();
        let r = d.path();
        let git = |args: &[&str]| {
            assert!(std::process::Command::new("git")
                .current_dir(r)
                .args([
                    "-c",
                    "user.name=t",
                    "-c",
                    "user.email=t@e",
                    "-c",
                    "commit.gpgsign=false"
                ])
                .args(args)
                .status()
                .unwrap()
                .success())
        };
        git(&["init", "-q", "-b", "main"]);
        std::fs::write(r.join("tokens.py"), "class Fresh:\n    pass\n").unwrap();
        std::fs::write(r.join("views.py"), "from tokens import StillUsed\n").unwrap();
        git(&["add", "-A"]);
        git(&["commit", "-qm", "x"]);
        let found = vec![
            Break {
                kind: BreakKind::RemovedExport,
                file: "tokens.py".into(),
                what: "`Unused` was removed".into(),
            },
            Break {
                kind: BreakKind::RemovedExport,
                file: "tokens.py".into(),
                what: "`StillUsed` was removed".into(),
            },
            Break {
                kind: BreakKind::ChangedSignature,
                file: "tokens.py".into(),
                what: "`make` changed".into(),
            },
            Break {
                kind: BreakKind::RemovedEndpoint,
                file: "openapi.yaml".into(),
                what: "GET /x was removed".into(),
            },
        ];
        let kept: Vec<String> = relevant(found.clone(), r, "HEAD", true)
            .into_iter()
            .map(|b| b.what)
            .collect();
        assert_eq!(kept, ["`StillUsed` was removed", "GET /x was removed"]);
        assert_eq!(relevant(found, r, "HEAD", false).len(), 4);
    }

    const OLD: &str = r##"
openapi: 3.1.0
paths:
  /invoices/{id}:
    get:
      responses:
        "200":
          content:
            application/json:
              schema: { $ref: "#/components/schemas/Invoice" }
  /invoices:
    post:
      requestBody:
        content:
          application/json:
            schema: { type: object, required: [amount], properties: { amount: { type: integer } } }
      responses: { "201": { description: created } }
  /legacy:
    get: { responses: { "200": { description: ok } } }
components:
  schemas:
    Invoice: { type: object, properties: { id: { type: string }, total: { type: integer }, note: { type: string } } }
"##;

    #[test]
    fn openapi_breaks() {
        let new = OLD
            .replace(
                "  /legacy:\n    get: { responses: { \"200\": { description: ok } } }\n",
                "",
            )
            .replace(
                "total: { type: integer }, note: { type: string }",
                "total: { type: string }",
            )
            .replace("required: [amount]", "required: [amount, currency]");
        let mut kinds: Vec<(BreakKind, String)> = openapi("openapi.yaml", OLD, &new)
            .into_iter()
            .map(|b| (b.kind, b.what))
            .collect();
        kinds.sort();
        assert_eq!(
            kinds,
            vec![
                (BreakKind::RemovedEndpoint, "GET /legacy was removed".into()),
                (
                    BreakKind::RemovedResponseField,
                    "GET /invoices/{id} 200: response field `note` was removed".into()
                ),
                (
                    BreakKind::NewRequiredInput,
                    "POST /invoices: request field `currency` is now required".into()
                ),
                (
                    BreakKind::ChangedType,
                    "GET /invoices/{id} 200: response field `total` changed from integer to string"
                        .into()
                ),
            ]
        );
        assert!(openapi("openapi.yaml", OLD, OLD).is_empty());
    }

    #[test]
    fn graphql_breaks() {
        let old = "type Invoice {\n  id: ID!\n  total: Int!\n  note: String\n}\ntype Query {\n  invoice(id: ID!): Invoice\n}\n";
        let new = "type Invoice {\n  id: ID!\n  total: Float!\n}\ntype Query {\n  invoice(id: ID!, tenant: String!): Invoice\n}\n";
        let whats: Vec<String> = graphql("schema.graphql", old, new)
            .into_iter()
            .map(|b| b.what)
            .collect();
        assert_eq!(
            whats,
            vec![
                "`Invoice.note` was removed",
                "`Invoice.total` changed from Int! to Float!",
                "`Query.invoice` now requires argument `tenant`"
            ]
        );
    }
}
