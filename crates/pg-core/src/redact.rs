//! Secret redaction for anything that is persisted or shown: events, step
//! output, reports and reviewer prompts.
//!
//! Three layers, because each alone misses cases: known secret values (keys we
//! loaded ourselves), well-known token formats, and JSON keys whose names say
//! they hold a secret.

use std::sync::{Arc, LazyLock, PoisonError, RwLock};

use regex::Regex;
use serde_json::Value;

pub const REDACTED: &str = "[REDACTED]";

/// Values shorter than this are not registered, so a short or empty variable
/// can't turn ordinary words into redaction markers.
const MIN_SECRET_LEN: usize = 8;

static TOKEN_PATTERNS: LazyLock<Vec<Regex>> = LazyLock::new(|| {
    [
        // Provider API keys (sk-..., sk-ant-..., sk-proj-...).
        r"\bsk-[A-Za-z0-9_\-]{20,}",
        // GitHub tokens.
        r"\bgh[pousr]_[A-Za-z0-9]{30,}",
        r"\bgithub_pat_[A-Za-z0-9_]{22,}",
        // GitLab tokens.
        r"\bgl(?:pat|dt|rt|cbt|ptt|ft|imt|agent|oas|soat|ffct)-[A-Za-z0-9_\-]{20,}",
        // AWS access key ids.
        r"\b(?:AKIA|ASIA)[0-9A-Z]{16}\b",
        // Slack tokens.
        r"\bxox[abprs]-[A-Za-z0-9\-]{10,}",
        // JWTs.
        r"\beyJ[A-Za-z0-9_\-]{10,}\.[A-Za-z0-9_\-]{10,}\.[A-Za-z0-9_\-]{10,}",
        // PEM private keys.
        r"-----BEGIN [A-Z ]*PRIVATE KEY-----[\s\S]*?-----END [A-Z ]*PRIVATE KEY-----",
        // Authorization header values.
        r"(?i)\bbearer\s+[A-Za-z0-9._~+/\-]{16,}=*",
        // URLs with embedded credentials: keep the scheme and host, drop user:pass.
        r"(?i)\b[a-z][a-z0-9+.\-]*://[^/\s:@]+:[^/\s@]+@",
    ]
    .iter()
    .filter_map(|p| Regex::new(p).ok())
    .collect()
});

static SECRET_KEY_NAME: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(
        r"(?i)(api[_-]?key|access[_-]?key|secret|token|passw(or)?d|authorization|cookie|private[_-]?key|credential|signature)",
    )
    .ok()
});

/// Cloning shares the registered secrets, so one registration covers every
/// component holding a copy.
#[derive(Debug, Clone, Default)]
pub struct Redactor {
    known: Arc<RwLock<Vec<String>>>,
}

impl Redactor {
    pub fn new() -> Self {
        Self::default()
    }

    /// Register a secret value we hold (e.g. an API key read from the environment).
    pub fn register(&self, secret: impl Into<String>) {
        let secret = secret.into();
        if secret.chars().count() < MIN_SECRET_LEN {
            return;
        }
        let mut known = self.known.write().unwrap_or_else(PoisonError::into_inner);
        if !known.contains(&secret) {
            known.push(secret);
            // Longest first so a secret containing another is replaced whole.
            known.sort_by_key(|s| std::cmp::Reverse(s.len()));
        }
    }

    pub fn redact_str(&self, text: &str) -> String {
        let mut out = text.to_owned();
        {
            let known = self.known.read().unwrap_or_else(PoisonError::into_inner);
            for secret in known.iter() {
                if out.contains(secret.as_str()) {
                    out = out.replace(secret.as_str(), REDACTED);
                }
            }
        }
        for pattern in TOKEN_PATTERNS.iter() {
            if pattern.is_match(&out) {
                out = pattern.replace_all(&out, REDACTED).into_owned();
            }
        }
        out
    }

    pub fn redact_json(&self, value: &Value) -> Value {
        match value {
            Value::String(s) => Value::String(self.redact_str(s)),
            Value::Array(items) => {
                Value::Array(items.iter().map(|v| self.redact_json(v)).collect())
            }
            Value::Object(map) => Value::Object(
                map.iter()
                    .map(|(k, v)| {
                        let v = if is_secret_key(k) && !v.is_null() && !v.is_boolean() {
                            Value::String(REDACTED.to_owned())
                        } else {
                            self.redact_json(v)
                        };
                        (k.clone(), v)
                    })
                    .collect(),
            ),
            other => other.clone(),
        }
    }
}

/// Whether `text` contains something formatted like a credential (API keys,
/// forge tokens, cloud keys, private keys, bearer tokens, URL passwords).
pub fn looks_like_secret(text: &str) -> bool {
    TOKEN_PATTERNS.iter().any(|p| p.is_match(text))
}

fn is_secret_key(key: &str) -> bool {
    // Token counts are usage data, not secrets.
    let lower = key.to_ascii_lowercase();
    if lower.contains("tokens") || lower.ends_with("_env") {
        return false;
    }
    SECRET_KEY_NAME.as_ref().is_some_and(|re| re.is_match(key))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn registered_values_are_masked() {
        let r = Redactor::new();
        r.register("hunter2-but-longer");
        assert_eq!(r.redact_str("pw=hunter2-but-longer;"), "pw=[REDACTED];");
    }

    #[test]
    fn short_values_are_not_registered() {
        let r = Redactor::new();
        r.register("a");
        r.register("");
        assert_eq!(r.redact_str("a cat"), "a cat");
    }

    #[test]
    fn known_token_formats_are_masked() {
        let r = Redactor::new();
        let samples = [
            "sk-ant-api03-abcdefghijklmnopqrstuvwxyz012345",
            "ghp_abcdefghijklmnopqrstuvwxyz0123456789",
            "glpat-abcdefghij0123456789xyz",
            "AKIAABCDEFGHIJKLMNOP",
            "Authorization: Bearer abcdefghijklmnop0123",
            "-----BEGIN OPENSSH PRIVATE KEY-----\nabc\n-----END OPENSSH PRIVATE KEY-----",
        ];
        for s in samples {
            let out = r.redact_str(s);
            assert!(out.contains(REDACTED), "not masked: {s} -> {out}");
            assert!(!out.contains("abcdefghij"), "leaked: {out}");
        }
    }

    #[test]
    fn url_credentials_are_masked_but_host_kept() {
        let out = Redactor::new().redact_str("postgres://user:pa55word@db:5432/x");
        assert_eq!(out, "[REDACTED]db:5432/x");
    }

    #[test]
    fn json_keys_named_like_secrets_are_masked() {
        let r = Redactor::new();
        let v = json!({
            "api_key": "abc",
            "nested": [{"Authorization": "xyz", "input_tokens": 12, "api_key_env": "X_KEY"}],
            "note": "fine",
        });
        assert_eq!(
            r.redact_json(&v),
            json!({
                "api_key": REDACTED,
                "nested": [{"Authorization": REDACTED, "input_tokens": 12, "api_key_env": "X_KEY"}],
                "note": "fine",
            })
        );
    }
}
