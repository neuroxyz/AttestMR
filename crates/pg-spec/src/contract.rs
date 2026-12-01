//! Interface contracts: the public surface the code must provide, fixed before
//! any code exists so hidden acceptance tests can be written against it.

use std::collections::BTreeSet;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Param {
    pub name: String,
    #[serde(rename = "type")]
    pub ty: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct HttpResponse {
    pub status: u16,
    pub description: String,
    /// JSON Schema of the response body, if it has one.
    #[serde(default)]
    pub schema: Option<Value>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ExitCode {
    pub code: i32,
    pub meaning: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ContractItem {
    /// A library function or method.
    Function {
        /// Import path: Python module ("orders.service"), TS module path, or Rust path.
        module: String,
        /// Function name, or `Class.method`.
        name: String,
        /// Full signature in the target language.
        signature: String,
        params: Vec<Param>,
        returns: String,
        /// Exceptions or error variants it can produce.
        #[serde(default)]
        errors: Vec<String>,
        description: String,
        requirements: Vec<String>,
    },
    HttpEndpoint {
        method: String,
        path: String,
        /// JSON Schema of the request body, if it has one.
        #[serde(default)]
        request_schema: Option<Value>,
        responses: Vec<HttpResponse>,
        description: String,
        requirements: Vec<String>,
    },
    CliCommand {
        /// The command line, e.g. "orders export --format csv".
        command: String,
        exit_codes: Vec<ExitCode>,
        description: String,
        requirements: Vec<String>,
    },
}

impl ContractItem {
    pub fn requirements(&self) -> &[String] {
        match self {
            ContractItem::Function { requirements, .. }
            | ContractItem::HttpEndpoint { requirements, .. }
            | ContractItem::CliCommand { requirements, .. } => requirements,
        }
    }

    fn requirements_mut(&mut self) -> &mut Vec<String> {
        match self {
            ContractItem::Function { requirements, .. }
            | ContractItem::HttpEndpoint { requirements, .. }
            | ContractItem::CliCommand { requirements, .. } => requirements,
        }
    }

    /// Identity used to spot duplicates.
    pub fn key(&self) -> String {
        match self {
            ContractItem::Function { module, name, .. } => format!("fn {module}::{name}"),
            ContractItem::HttpEndpoint { method, path, .. } => {
                format!("http {} {path}", method.to_ascii_uppercase())
            }
            ContractItem::CliCommand { command, .. } => format!("cli {command}"),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct InterfaceContract {
    pub items: Vec<ContractItem>,
}

fn is_identifier(s: &str) -> bool {
    let mut chars = s.chars();
    chars
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

fn schema_ok(schema: &Option<Value>) -> Result<(), String> {
    match schema {
        None => Ok(()),
        Some(s) => jsonschema::validator_for(s)
            .map(|_| ())
            .map_err(|e| e.to_string()),
    }
}

/// Checks a model-drafted contract. Returns the items that pass and a note
/// for every item or reference that was dropped.
pub fn validate_contract(
    draft: InterfaceContract,
    requirement_ids: &BTreeSet<String>,
) -> (InterfaceContract, Vec<String>) {
    let mut notes = Vec::new();
    let mut seen = BTreeSet::new();
    let mut items = Vec::new();
    for mut item in draft.items {
        let problem = match &item {
            ContractItem::Function {
                module,
                name,
                signature,
                params,
                ..
            } => {
                let module_ok = !module.is_empty()
                    && module
                        .chars()
                        .all(|c| c.is_ascii_alphanumeric() || "_./:-@".contains(c));
                let name_ok =
                    name.split('.').all(is_identifier) || name.split("::").all(is_identifier);
                if !module_ok || !name_ok {
                    Some(format!(
                        "invalid module or function name {module:?} {name:?}"
                    ))
                } else if signature.trim().is_empty() {
                    Some(format!("{name} has no signature"))
                } else if params
                    .iter()
                    .any(|p| !is_identifier(p.name.trim_start_matches(['*', '&'])))
                {
                    Some(format!("{name} has an invalid parameter name"))
                } else {
                    None
                }
            }
            ContractItem::HttpEndpoint {
                method,
                path,
                request_schema,
                responses,
                ..
            } => {
                let methods = ["GET", "POST", "PUT", "PATCH", "DELETE", "HEAD", "OPTIONS"];
                if !methods.contains(&method.to_ascii_uppercase().as_str()) {
                    Some(format!("unknown HTTP method {method:?}"))
                } else if !path.starts_with('/') || path.chars().any(char::is_whitespace) {
                    Some(format!("invalid path {path:?}"))
                } else if responses.is_empty()
                    || responses.iter().any(|r| !(100..=599).contains(&r.status))
                {
                    Some(format!(
                        "{method} {path} needs responses with valid status codes"
                    ))
                } else if let Err(e) = schema_ok(request_schema)
                    .and_then(|_| responses.iter().try_for_each(|r| schema_ok(&r.schema)))
                {
                    Some(format!("{method} {path} has an invalid JSON schema: {e}"))
                } else {
                    None
                }
            }
            ContractItem::CliCommand {
                command,
                exit_codes,
                ..
            } => {
                if command.trim().is_empty() {
                    Some("empty CLI command".to_owned())
                } else if exit_codes.iter().any(|e| !(0..=255).contains(&e.code)) {
                    Some(format!("{command:?} has exit codes outside 0-255"))
                } else {
                    None
                }
            }
        };
        if let Some(p) = problem {
            notes.push(format!("dropped contract item: {p}"));
            continue;
        }
        if !seen.insert(item.key()) {
            notes.push(format!("dropped duplicate contract item {}", item.key()));
            continue;
        }
        let key = item.key();
        let reqs = item.requirements_mut();
        let unknown: Vec<String> = reqs
            .iter()
            .filter(|r| !requirement_ids.contains(*r))
            .cloned()
            .collect();
        if !unknown.is_empty() {
            notes.push(format!(
                "{key} referenced unknown requirements {}",
                unknown.join(", ")
            ));
            reqs.retain(|r| requirement_ids.contains(r));
        }
        if let ContractItem::HttpEndpoint { method, .. } = &mut item {
            *method = method.to_ascii_uppercase();
        }
        items.push(item);
    }
    (InterfaceContract { items }, notes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn ids() -> BTreeSet<String> {
        ["REQ-001".to_owned(), "REQ-002".to_owned()].into()
    }

    #[test]
    fn valid_items_pass_and_methods_are_normalised() {
        let draft: InterfaceContract = serde_json::from_value(json!({"items": [
            {"kind": "function", "module": "leave.service", "name": "submit_request",
             "signature": "def submit_request(employee_id: int, start: date, end: date, reason: str) -> LeaveRequest",
             "params": [{"name": "employee_id", "type": "int"}], "returns": "LeaveRequest",
             "errors": ["ValueError"], "description": "x", "requirements": ["REQ-001", "REQ-009"]},
            {"kind": "http_endpoint", "method": "post", "path": "/leave-requests",
             "request_schema": {"type": "object", "required": ["start"]},
             "responses": [{"status": 201, "description": "created"}], "description": "x", "requirements": ["REQ-002"]},
            {"kind": "cli_command", "command": "leave export", "exit_codes": [{"code": 0, "meaning": "ok"}],
             "description": "x", "requirements": []}
        ]}))
        .unwrap();
        let (c, notes) = validate_contract(draft, &ids());
        assert_eq!(c.items.len(), 3);
        assert_eq!(c.items[0].requirements(), ["REQ-001"]);
        assert!(notes[0].contains("REQ-009"));
        assert!(
            matches!(&c.items[1], ContractItem::HttpEndpoint { method, .. } if method == "POST")
        );
    }

    #[test]
    fn invalid_items_are_dropped_with_notes() {
        let draft: InterfaceContract = serde_json::from_value(json!({"items": [
            {"kind": "function", "module": "m", "name": "drop table", "signature": "x", "params": [], "returns": "", "description": "", "requirements": []},
            {"kind": "http_endpoint", "method": "FETCH", "path": "/x", "responses": [{"status": 200, "description": ""}], "description": "", "requirements": []},
            {"kind": "http_endpoint", "method": "GET", "path": "x y", "responses": [{"status": 200, "description": ""}], "description": "", "requirements": []},
            {"kind": "http_endpoint", "method": "GET", "path": "/ok", "responses": [{"status": 200, "description": "", "schema": {"type": 12}}], "description": "", "requirements": []},
            {"kind": "cli_command", "command": "tool", "exit_codes": [{"code": 300, "meaning": ""}], "description": "", "requirements": []},
            {"kind": "cli_command", "command": "tool2", "exit_codes": [], "description": "", "requirements": []},
            {"kind": "cli_command", "command": "tool2", "exit_codes": [], "description": "", "requirements": []}
        ]}))
        .unwrap();
        let (c, notes) = validate_contract(draft, &ids());
        assert_eq!(c.items.len(), 1);
        assert_eq!(notes.len(), 6, "{notes:?}");
    }
}
