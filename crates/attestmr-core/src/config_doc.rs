//! The configuration reference in the book, rendered from the JSON schema so
//! it cannot drift from the code.

use serde_json::{Map, Value};

fn resolve<'a>(root: &'a Value, node: &'a Value) -> &'a Value {
    // `Option<T>` fields are `anyOf: [T, null]`; document them as T.
    if let Some(alts) = node.get("anyOf").and_then(Value::as_array) {
        let real: Vec<&Value> = alts
            .iter()
            .filter(|a| a.get("type").and_then(Value::as_str) != Some("null"))
            .collect();
        if let [only] = real.as_slice() {
            return resolve(root, only);
        }
    }
    match node
        .get("$ref")
        .and_then(Value::as_str)
        .and_then(|r| r.strip_prefix("#/$defs/"))
    {
        Some(name) => root.pointer(&format!("/$defs/{name}")).unwrap_or(node),
        None => node,
    }
}

fn is_table(root: &Value, node: &Value) -> bool {
    resolve(root, node).get("properties").is_some()
}

/// Allowed values of an enum (plain or `oneOf` of consts/enums).
fn choices(node: &Value) -> Vec<String> {
    let mut out = Vec::new();
    if let Some(e) = node.get("enum").and_then(Value::as_array) {
        out.extend(
            e.iter()
                .filter_map(|v| v.as_str().map(|s| format!("`\"{s}\"`"))),
        );
    }
    if let Some(c) = node.get("const").and_then(Value::as_str) {
        out.push(format!("`\"{c}\"`"));
    }
    for alt in node
        .get("oneOf")
        .or_else(|| node.get("anyOf"))
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        out.extend(choices(alt));
    }
    out
}

fn type_name(root: &Value, node: &Value) -> String {
    let r = resolve(root, node);
    let opts = choices(r);
    if !opts.is_empty() {
        return format!("one of {}", opts.join(", "));
    }
    let t: Vec<&str> = match r.get("type") {
        Some(Value::String(s)) => vec![s.as_str()],
        Some(Value::Array(a)) => a
            .iter()
            .filter_map(Value::as_str)
            .filter(|s| *s != "null")
            .collect(),
        _ => Vec::new(),
    };
    if let Some(any) = r.get("anyOf").and_then(Value::as_array) {
        let inner: Vec<String> = any
            .iter()
            .filter(|v| v.get("type").and_then(Value::as_str) != Some("null"))
            .map(|v| type_name(root, v))
            .collect();
        if !inner.is_empty() {
            return format!("{} (optional)", inner.join(" or "));
        }
    }
    match t.first().copied() {
        Some("array") => format!(
            "list of {}",
            r.get("items")
                .map(|i| type_name(root, i))
                .unwrap_or_else(|| "values".into())
        ),
        Some("object") => match r.get("additionalProperties") {
            Some(v @ Value::Object(_)) => format!("table of {}", type_name(root, v)),
            _ => "table".into(),
        },
        Some("integer") => "integer".into(),
        Some("number") => "number".into(),
        Some("boolean") => "boolean".into(),
        Some("string") => "string".into(),
        _ => "value".into(),
    }
}

fn default_of(node: &Value) -> String {
    match node.get("default") {
        None | Some(Value::Null) => String::new(),
        Some(Value::Object(m)) if m.is_empty() => String::new(),
        Some(Value::Object(_)) => "see below".into(),
        Some(v) => {
            let s = v.to_string();
            if s.len() > 60 {
                "see `attestmr init`".into()
            } else {
                format!("`{s}`")
            }
        }
    }
}

fn describe(root: &Value, node: &Value) -> String {
    node.get("description")
        .or_else(|| resolve(root, node).get("description"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .replace('\n', " ")
        .replace('|', "\\|")
}

fn section(root: &Value, path: &str, node: &Value, out: &mut String) {
    let r = resolve(root, node);
    let Some(props) = r.get("properties").and_then(Value::as_object) else {
        return;
    };
    out.push_str(&format!("\n## `[{path}]`\n\n"));
    if let Some(d) = r.get("description").and_then(Value::as_str) {
        out.push_str(&format!("{}\n\n", d.replace('\n', " ")));
    }
    let mut nested: Vec<(String, &Value)> = Vec::new();
    let leaf: Map<String, Value> = props
        .iter()
        .filter(|(k, v)| {
            let rv = resolve(root, v);
            if is_table(root, v) {
                nested.push((format!("{path}.{k}"), v));
                false
            } else if let Some(ap) = rv
                .get("additionalProperties")
                .filter(|ap| is_table(root, ap))
            {
                nested.push((format!("{path}.{k}.<name>"), ap));
                true
            } else {
                true
            }
        })
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    if !leaf.is_empty() {
        out.push_str("| Key | Type | Default | Description |\n|---|---|---|---|\n");
        for (k, v) in &leaf {
            out.push_str(&format!(
                "| `{k}` | {} | {} | {} |\n",
                type_name(root, v),
                default_of(v),
                describe(root, v)
            ));
        }
    }
    for (p, v) in nested {
        section(root, &p, v, out);
    }
}

pub fn render(schema: &Value) -> String {
    let mut out = String::from(
        "# Configuration reference\n\n<!-- Generated from docs/config.schema.json by the attestmr-core tests; do not edit by hand. -->\n\nAttestMR reads `attestmr.toml` from the repository root. Every section is optional and unknown keys are rejected. `attestmr init` writes a commented starting point. The machine-readable schema is [`config.schema.json`](../config.schema.json).\n",
    );
    for (k, v) in schema
        .get("properties")
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
    {
        if is_table(schema, v) {
            section(schema, k, v, &mut out);
        } else if let Some(ap) = resolve(schema, v)
            .get("additionalProperties")
            .filter(|ap| is_table(schema, ap))
        {
            out.push_str(&format!("\n## `[{k}]`\n\n{}\n", describe(schema, v)));
            section(schema, &format!("{k}.<name>"), ap, &mut out);
        } else {
            out.push_str(&format!(
                "\n## `[{k}]`\n\n{} Each entry is {}.\n",
                describe(schema, v),
                type_name(schema, v)
            ));
        }
    }
    out
}
