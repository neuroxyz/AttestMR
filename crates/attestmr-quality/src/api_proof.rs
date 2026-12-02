//! Breaking API changes, shown with a request: an old client's call, built
//! from the old OpenAPI document, is sent to the old code and to the new.
//! It works on the old code and fails on the new, so the break is a fact
//! about the running service, not only about the document.
//!
//! The calls run through the hidden-test runner, so the service starts the
//! same way as for acceptance tests, in every supported language.

use std::path::Path;

use attestmr_analysis::api_diff::{Break, BreakKind};
use attestmr_spec::hidden::workspace::Outcome;
use attestmr_spec::hidden::{HiddenSuite, HiddenTest, TestLanguage};
use serde::Serialize;
use serde_json::{json, Value};

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ApiProof {
    pub what: String,
    /// The old client's request: method, path and body.
    pub request: String,
    /// Works on the old code, fails on the new.
    pub proven: bool,
    pub note: String,
}

/// An old client's call for one break.
#[derive(Debug, Clone, PartialEq)]
pub struct OldCall {
    pub what: String,
    pub method: String,
    pub path: String,
    pub body: Option<Value>,
    /// Response field the old client reads, with its old JSON type.
    pub reads: Option<(String, String)>,
}

fn parse_doc(path: &str, text: &str) -> Option<Value> {
    if path.ends_with(".json") {
        serde_json::from_str(text).ok()
    } else {
        serde_norway::from_str(text).ok()
    }
}

fn deref<'a>(doc: &'a Value, v: &'a Value) -> &'a Value {
    match v
        .get("$ref")
        .and_then(Value::as_str)
        .and_then(|r| r.strip_prefix('#'))
    {
        Some(p) => doc.pointer(p).unwrap_or(v),
        None => v,
    }
}

/// A value an old client would plausibly send for `schema`.
pub fn example(doc: &Value, schema: &Value, depth: u32) -> Value {
    let s = deref(doc, schema);
    if let Some(e) = s.get("example") {
        return e.clone();
    }
    if let Some(e) = s
        .get("enum")
        .and_then(Value::as_array)
        .and_then(|a| a.first())
    {
        return e.clone();
    }
    if depth > 4 {
        return Value::Null;
    }
    match s.get("type").and_then(Value::as_str).unwrap_or("object") {
        "integer" => json!(1),
        "number" => json!(1.5),
        "boolean" => json!(true),
        "string" => match s.get("format").and_then(Value::as_str) {
            Some("email") => json!("old.client@example.com"),
            Some("date") => json!("2024-01-01"),
            Some("date-time") => json!("2024-01-01T00:00:00Z"),
            Some("uuid") => json!("00000000-0000-4000-8000-000000000001"),
            _ => json!("x"),
        },
        "array" => json!([example(
            doc,
            s.get("items").unwrap_or(&Value::Null),
            depth + 1
        )]),
        _ => {
            // Only what the old document required: a minimal old client.
            let required: Vec<&str> = s
                .get("required")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .collect();
            let props = s.get("properties").and_then(Value::as_object);
            let mut o = serde_json::Map::new();
            for name in required {
                let p = props.and_then(|p| p.get(name)).unwrap_or(&Value::Null);
                o.insert(name.to_owned(), example(doc, p, depth + 1));
            }
            Value::Object(o)
        }
    }
}

fn backticked(s: &str) -> Option<String> {
    let a = s.find('`')?;
    let b = s[a + 1..].find('`')?;
    Some(s[a + 1..a + 1 + b].to_owned())
}

/// Old clients' calls for the OpenAPI breaks among `breaks`.
pub fn old_calls(
    breaks: &[Break],
    files: &[attestmr_analysis::cheating::FileVersions],
) -> Vec<OldCall> {
    let mut out = Vec::new();
    for b in breaks {
        let Some(old) = files
            .iter()
            .find(|f| f.path == b.file)
            .and_then(|f| f.base.as_deref())
            .and_then(|t| parse_doc(&b.file, t))
        else {
            continue;
        };
        let mut words = b.what.split_whitespace();
        let (Some(method), Some(path)) = (words.next(), words.next()) else {
            continue;
        };
        let path_key = path.trim_end_matches(':');
        let Some(op) = old.pointer(&format!(
            "/paths/{}/{}",
            path_key.replace('~', "~0").replace('/', "~1"),
            method.to_lowercase()
        )) else {
            continue;
        };
        let params: Vec<&Value> = op
            .get("parameters")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .collect();
        let mut url = path_key.to_owned();
        let mut query = Vec::new();
        for p in params.iter().map(|p| deref(&old, p)) {
            let (Some(name), Some(place)) = (
                p.get("name").and_then(Value::as_str),
                p.get("in").and_then(Value::as_str),
            ) else {
                continue;
            };
            let v = example(&old, p.get("schema").unwrap_or(&Value::Null), 0);
            let text = match &v {
                Value::String(s) => s.clone(),
                other => other.to_string(),
            };
            match place {
                "path" => url = url.replace(&format!("{{{name}}}"), &text),
                "query" if p.get("required") == Some(&Value::Bool(true)) => {
                    query.push(format!("{name}={text}"))
                }
                _ => {}
            }
        }
        if !query.is_empty() {
            url = format!("{url}?{}", query.join("&"));
        }
        let body = op
            .pointer("/requestBody/content/application~1json/schema")
            .map(|s| example(&old, s, 0));
        let reads = match b.kind {
            BreakKind::RemovedResponseField | BreakKind::ChangedType => {
                let status = b
                    .what
                    .split_whitespace()
                    .nth(2)
                    .unwrap_or("")
                    .trim_end_matches(':');
                let field = backticked(&b.what);
                let ty = op
                    .pointer(&format!("/responses/{status}"))
                    .map(|r| deref(&old, r))
                    .and_then(|r| r.pointer("/content/application~1json/schema"))
                    .map(|s| deref(&old, s))
                    .and_then(|s| {
                        field
                            .as_ref()
                            .and_then(|f| s.pointer(&format!("/properties/{f}")))
                    })
                    .map(|p| {
                        deref(&old, p)
                            .get("type")
                            .and_then(Value::as_str)
                            .unwrap_or("object")
                            .to_owned()
                    });
                field.zip(ty)
            }
            BreakKind::RemovedEndpoint | BreakKind::NewRequiredInput => None,
            _ => continue,
        };
        out.push(OldCall {
            what: b.what.clone(),
            method: method.to_uppercase(),
            path: url,
            body,
            reads,
        });
    }
    out
}

fn hex(v: &Value) -> String {
    v.to_string().bytes().map(|b| format!("{b:02x}")).collect()
}

/// The old client's call as a test that passes when the call works.
pub fn test_code(
    i: usize,
    c: &OldCall,
    language: TestLanguage,
    headers: &std::collections::BTreeMap<String, String>,
) -> HiddenTest {
    let key = format!("test_api_break_{i}");
    let body = c.body.as_ref().map(hex);
    // Header values are test credentials: hex keeps them out of the
    // runner's failure messages, which quote source lines.
    let headers = hex(&serde_json::to_value(headers).unwrap_or_default());
    let code = match language {
        // Old-client calls are black-box HTTP requests, written as pytest.
        TestLanguage::Python | TestLanguage::Native => {
            let mut s = String::from("import json\n\n\n");
            s.push_str(&format!("def {key}(api):\n"));
            s.push_str(&format!(
                "    body = {}\n",
                body.map(|h| format!("json.loads(bytes.fromhex(\"{h}\").decode())"))
                    .unwrap_or_else(|| "None".into())
            ));
            s.push_str(&format!(
                "    headers = json.loads(bytes.fromhex(\"{headers}\").decode())\n"
            ));
            s.push_str(&format!(
                "    status, data = api.request({:?}, {:?}, json_body=body, headers=headers)\n",
                c.method, c.path
            ));
            s.push_str("    assert status < 400, f\"status {status}: {data}\"\n");
            if let Some((field, ty)) = &c.reads {
                let check = match ty.as_str() {
                    "integer" => "isinstance(v, int) and not isinstance(v, bool)",
                    "number" => "isinstance(v, (int, float)) and not isinstance(v, bool)",
                    "string" => "isinstance(v, str)",
                    "boolean" => "isinstance(v, bool)",
                    "array" => "isinstance(v, list)",
                    _ => "isinstance(v, dict)",
                };
                s.push_str(&format!("    assert isinstance(data, dict) and {field:?} in data, f\"no {field} in {{data}}\"\n"));
                s.push_str(&format!("    v = data[{field:?}]\n    assert v is None or ({check}), f\"{field} is {{v!r}}, not {ty}\"\n"));
            }
            s
        }
        TestLanguage::TypeScript => {
            let mut s = String::from("import { api } from \"./harness\";\n\n");
            s.push_str(&format!("test({key:?}, async () => {{\n"));
            s.push_str(&format!(
                "  const body = {};\n",
                body.map(|h| format!("JSON.parse(Buffer.from(\"{h}\", \"hex\").toString())"))
                    .unwrap_or_else(|| "undefined".into())
            ));
            s.push_str(&format!(
                "  const headers = JSON.parse(Buffer.from(\"{headers}\", \"hex\").toString());\n"
            ));
            s.push_str(&format!(
                "  const r = await api({:?}, {:?}, body, headers);\n",
                c.method, c.path
            ));
            s.push_str("  expect(r.status).toBeLessThan(400);\n");
            if let Some((field, ty)) = &c.reads {
                let js = match ty.as_str() {
                    "integer" => "Number.isInteger(v)",
                    "number" => "typeof v === \"number\"",
                    "string" => "typeof v === \"string\"",
                    "boolean" => "typeof v === \"boolean\"",
                    "array" => "Array.isArray(v)",
                    _ => "typeof v === \"object\"",
                };
                s.push_str(&format!("  const d = r.body as Record<string, unknown>;\n  expect(d).toHaveProperty({field:?});\n  const v = d[{field:?}];\n  expect(v === null || {js}).toBe(true);\n"));
            }
            s.push_str("});\n");
            s
        }
    };
    HiddenTest {
        key,
        requirement: "API".into(),
        criterion: 1,
        code,
        path: None,
    }
}

/// Runs each old call against the base and the head.
#[allow(clippy::too_many_arguments)]
pub async fn prove(
    calls: &[OldCall],
    spec: &attestmr_spec::Spec,
    repo: &Path,
    base: &str,
    head: &str,
    project: &attestmr_core::config::ProjectConfig,
    headers: &std::collections::BTreeMap<String, String>,
    sandbox: &dyn attestmr_sandbox::Sandbox,
    config: &attestmr_core::config::SandboxConfig,
) -> Result<Vec<ApiProof>, crate::QualityError> {
    if calls.is_empty() || project.serve_command.is_none() {
        return Ok(Vec::new());
    }
    let language = attestmr_spec::hidden::conventions::detect(repo, &project.languages)
        .map(|c| c.language)
        .unwrap_or(TestLanguage::Python);
    let suite = HiddenSuite {
        run_id: "api-proof".into(),
        spec_hash: String::new(),
        language,
        author_model: "attestmr".into(),
        tests: calls
            .iter()
            .enumerate()
            .map(|(i, c)| test_code(i, c, language, headers))
            .collect(),
        unverified: vec![],
        dropped: vec![],
        native_language: None,
    };
    // The runner starts the service only for a contract with HTTP endpoints.
    let mut spec = spec.clone();
    spec.contract = serde_json::from_value(json!({"items": [
        {"kind": "http_endpoint", "method": "GET", "path": "/", "responses": [], "description": "old clients", "requirements": []}
    ]}))
    .unwrap_or_default();
    use attestmr_spec::hidden::runner::run_against_branch;
    let err = |e: attestmr_spec::hidden::HiddenError| crate::QualityError::Config(e.to_string());
    let before = run_against_branch(&suite, &spec, repo, base, project, sandbox, config)
        .await
        .map_err(err)?;
    let after = run_against_branch(&suite, &spec, repo, head, project, sandbox, config)
        .await
        .map_err(err)?;
    let mut out = Vec::new();
    for (t, c) in suite.tests.iter().zip(calls) {
        let request = format!(
            "{} {}{}",
            c.method,
            c.path,
            c.body.as_ref().map(|b| format!(" {b}")).unwrap_or_default()
        );
        let msg = |o: Option<&Outcome>| match o {
            Some(Outcome::Failed { message }) | Some(Outcome::Error { message }) => message
                .lines()
                .next()
                .unwrap_or("")
                .chars()
                .take(200)
                .collect(),
            Some(Outcome::Passed) => "worked".to_owned(),
            _ => "did not run".to_owned(),
        };
        let (b, a) = (before.results.get(&t.key), after.results.get(&t.key));
        let (proven, note) = if let Some(e) = before
            .infrastructure_error
            .as_ref()
            .or(after.infrastructure_error.as_ref())
        {
            (
                false,
                format!(
                    "the service could not be run: {}",
                    e.chars().take(200).collect::<String>()
                ),
            )
        } else if b != Some(&Outcome::Passed) {
            (
                false,
                format!(
                    "the old client's call fails on the old code too ({}), so it shows nothing",
                    msg(b)
                ),
            )
        } else if a == Some(&Outcome::Passed) {
            (
                false,
                "the old client's call still works on the new code".to_owned(),
            )
        } else {
            (
                true,
                format!("works on the old code, fails on the new: {}", msg(a)),
            )
        };
        out.push(ApiProof {
            what: c.what.clone(),
            request,
            proven,
            note,
        });
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use attestmr_analysis::cheating::FileVersions;

    const OLD: &str = r##"openapi: 3.0.0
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
            schema:
              type: object
              required: [item]
              properties: {item: {type: string}, note: {type: string}}
      responses: {"201": {description: ok}}
components:
  schemas:
    Order:
      type: object
      properties: {id: {type: integer}, total: {type: number}}
"##;

    #[test]
    fn old_calls_come_from_the_old_document() {
        let new = OLD
            .replace(
                "properties: {id: {type: integer}, total: {type: number}}",
                "properties: {id: {type: integer}}",
            )
            .replace("required: [item]", "required: [item, currency]");
        let files = vec![FileVersions {
            path: "openapi.yaml".into(),
            base: Some(OLD.into()),
            head: Some(new.clone()),
        }];
        let breaks = attestmr_analysis::api_diff::breaks(&files);
        let calls = old_calls(&breaks, &files);
        assert_eq!(calls.len(), 2, "{breaks:?}");
        let get = calls.iter().find(|c| c.method == "GET").unwrap();
        assert_eq!(get.path, "/orders/1");
        assert_eq!(get.reads, Some(("total".into(), "number".into())));
        let post = calls.iter().find(|c| c.method == "POST").unwrap();
        assert_eq!(
            post.body,
            Some(json!({"item": "x"})),
            "only what the old document required"
        );
        let auth =
            std::collections::BTreeMap::from([("Authorization".to_owned(), "Bearer t".to_owned())]);
        let py = test_code(0, get, TestLanguage::Python, &auth).code;
        assert!(
            !py.contains("Bearer"),
            "credentials are not in the source as text"
        );
        assert!(
            py.contains("api.request(\"GET\", \"/orders/1\"") && py.contains("\"total\" in data"),
            "{py}"
        );
        let ts = test_code(1, post, TestLanguage::TypeScript, &auth).code;
        assert!(
            ts.contains("await api(\"POST\", \"/orders\", body, headers)"),
            "{ts}"
        );
    }
}
