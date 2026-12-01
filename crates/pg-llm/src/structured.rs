//! Structured output: ask for JSON matching a schema, validate it locally, and
//! retry with the validation error.
//!
//! Local validation runs even when the provider enforces the schema natively,
//! because model output is untrusted input to the rest of the pipeline.

use schemars::JsonSchema;
use serde::de::DeserializeOwned;
use serde_json::Value;

use crate::error::LlmError;
use crate::provider::LlmProvider;
use crate::types::{CompletionRequest, CompletionResponse, Message, StopReason};

/// Retries after the first attempt.
pub const MAX_REPAIRS: u32 = 2;

#[derive(Debug, Clone)]
pub struct Structured<T> {
    pub value: T,
    /// Every response, including rejected ones, for usage and audit.
    pub responses: Vec<CompletionResponse>,
}

pub async fn complete_structured<T>(
    provider: &dyn LlmProvider,
    mut req: CompletionRequest,
) -> Result<Structured<T>, LlmError>
where
    T: DeserializeOwned + JsonSchema,
{
    let schema = serde_json::to_value(schemars::schema_for!(T)).map_err(|e| LlmError::Decode {
        provider: provider.name().to_owned(),
        message: format!("schema serialisation: {e}"),
    })?;
    let validator = jsonschema::validator_for(&schema).map_err(|e| LlmError::Decode {
        provider: provider.name().to_owned(),
        message: format!("invalid schema for output type: {e}"),
    })?;

    let instruction = format!(
        "Respond with a single JSON value that conforms to this JSON Schema, and nothing else: \
         no prose, no Markdown code fences.\n{}",
        serde_json::to_string(&schema).unwrap_or_default()
    );
    req.system = Some(match req.system.take() {
        Some(s) => format!("{s}\n\n{instruction}"),
        None => instruction,
    });
    if provider.native_structured_output() {
        req.json_schema = Some(schema.clone());
    }

    let mut responses = Vec::new();
    let mut last_error = String::new();
    for attempt in 0..=MAX_REPAIRS {
        let resp = provider.complete(&req).await?;
        let checked = check::<T>(&validator, &resp);
        let text = resp.text.clone();
        responses.push(resp);
        match checked {
            Ok(value) => return Ok(Structured { value, responses }),
            Err(error) => {
                tracing::debug!(provider = provider.name(), attempt, %error, "structured output rejected");
                last_error = error.clone();
                req.messages.push(Message::assistant(text));
                req.messages.push(Message::user(format!(
                    "That response was rejected: {error}\nReply again with only the corrected JSON value."
                )));
            }
        }
    }
    Err(LlmError::StructuredOutput {
        attempts: MAX_REPAIRS + 1,
        last_error,
    })
}

fn check<T: DeserializeOwned>(
    validator: &jsonschema::Validator,
    resp: &CompletionResponse,
) -> Result<T, String> {
    if resp.stop == StopReason::MaxTokens {
        return Err("the output was cut off at the token limit; answer more concisely".to_owned());
    }
    let json_text =
        extract_json(&resp.text).ok_or_else(|| "no JSON value found in the response".to_owned())?;
    let value: Value =
        serde_json::from_str(json_text).map_err(|e| format!("not valid JSON: {e}"))?;
    let errors: Vec<String> = validator
        .iter_errors(&value)
        .take(10)
        .map(|e| {
            let path = e.instance_path().to_string();
            format!("at {}: {e}", if path.is_empty() { "/" } else { &path })
        })
        .collect();
    if !errors.is_empty() {
        return Err(format!("does not match the schema: {}", errors.join("; ")));
    }
    serde_json::from_value(value).map_err(|e| format!("does not match the expected structure: {e}"))
}

/// Finds the JSON value in a response, tolerating a surrounding code fence or
/// a sentence before it, which models produce despite instructions.
fn extract_json(text: &str) -> Option<&str> {
    let trimmed = text.trim();
    if let Some(inner) = trimmed.strip_prefix("```") {
        let inner = inner.trim_start_matches(|c: char| c.is_ascii_alphabetic());
        if let Some(end) = inner.rfind("```") {
            return Some(inner[..end].trim());
        }
    }
    let start = trimmed.find(['{', '['])?;
    let end = trimmed.rfind(['}', ']'])?;
    (end >= start).then(|| &trimmed[start..=end])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_from_fences_and_prose() {
        assert_eq!(extract_json("```json\n{\"a\":1}\n```"), Some("{\"a\":1}"));
        assert_eq!(
            extract_json("Here you go: {\"a\":1} hope it helps"),
            Some("{\"a\":1}")
        );
        assert_eq!(extract_json("[1,2]"), Some("[1,2]"));
        assert_eq!(extract_json("no json"), None);
    }
}
