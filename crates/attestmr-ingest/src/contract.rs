//! Derives the interface contract from the requirements and the repository's
//! existing public interface.

use std::collections::BTreeSet;
use std::path::Path;

use attestmr_analysis::InterfaceSummary;
use attestmr_core::config::Language;
use attestmr_core::Role;
use attestmr_llm::{
    complete_structured, untrusted_block, CompletionRequest, LlmProvider, DATA_POLICY,
};
use attestmr_spec::{validate_contract, InterfaceContract, Priority, Requirement};
use sha2::{Digest, Sha256};

use crate::error::IngestError;

const PROMPT_VERSION: u32 = 1;
/// Characters of existing interface given to the model.
const INTERFACE_BUDGET: usize = 12_000;

fn system_prompt(languages: &[Language]) -> String {
    let langs: Vec<String> = languages
        .iter()
        .map(|l| format!("{l:?}").to_lowercase())
        .collect();
    let langs = if langs.is_empty() {
        "the repository's language".to_owned()
    } else {
        langs.join(", ")
    };
    format!(
        "You define the interface contract that code for a set of requirements must provide, before the code exists. \
         Hidden acceptance tests will be written against this contract, so it must let every acceptance criterion be \
         exercised through public behaviour.\n\n{DATA_POLICY}\n\n\
         Rules:\n\
         - Use the minimal public surface: library functions or methods with full typed signatures in {langs}; HTTP \
           endpoints with JSON Schemas for request and response bodies and every status code; CLI commands with exit codes.\n\
         - Match the naming, module layout and style of the existing public interface where one is shown.\n\
         - Reuse an existing function or endpoint when it already fits; do not rename existing ones.\n\
         - List the requirement ids each item serves.\n\
         - Describe behaviour, never implementation."
    )
}

fn cache_key(
    requirements: &[Requirement],
    interface: &str,
    languages: &[Language],
    model: &str,
) -> String {
    let key = serde_json::json!({
        "prompt_version": PROMPT_VERSION,
        "model": model,
        "requirements": requirements,
        "interface": interface,
        "languages": languages,
    });
    hex::encode(Sha256::digest(key.to_string().as_bytes()))
}

pub async fn derive_contract(
    provider: &dyn LlmProvider,
    requirements: &[Requirement],
    interface: &InterfaceSummary,
    languages: &[Language],
    cache_dir: Option<&Path>,
) -> Result<(InterfaceContract, Vec<String>), IngestError> {
    if requirements.is_empty() {
        return Ok((InterfaceContract::default(), Vec::new()));
    }
    let rendered = interface.render(INTERFACE_BUDGET);
    let key = cache_key(requirements, &rendered, languages, provider.model());
    let cache_path = cache_dir.map(|d| d.join(format!("contract-{key}.json")));
    let cached = cache_path
        .as_ref()
        .and_then(|p| std::fs::read(p).ok())
        .and_then(|b| serde_json::from_slice::<InterfaceContract>(&b).ok());

    let draft = match cached {
        Some(c) => c,
        None => {
            let reqs = serde_json::to_string_pretty(requirements).unwrap_or_default();
            let mut user = String::from("Requirements (derived from business documents):\n");
            user.push_str(&untrusted_block("requirements", &reqs));
            user.push_str("\n\nExisting public interface of the repository:\n");
            let shown = if rendered.is_empty() {
                "(none found: this is new code)".to_owned()
            } else {
                rendered
            };
            user.push_str(&untrusted_block("repository public interface", &shown));
            let req = CompletionRequest::new(Role::Triage)
                .system(system_prompt(languages))
                .user(user);
            let draft = complete_structured::<InterfaceContract>(provider, req)
                .await
                .map_err(|e| IngestError::Extraction(format!("interface contract: {e}")))?
                .value;
            if let Some(p) = &cache_path {
                if let Some(dir) = p.parent() {
                    std::fs::create_dir_all(dir)?;
                }
                std::fs::write(p, serde_json::to_vec_pretty(&draft).unwrap_or_default())?;
            }
            draft
        }
    };

    let ids: BTreeSet<String> = requirements.iter().map(|r| r.id.clone()).collect();
    let (contract, mut notes) = validate_contract(draft, &ids);
    let covered: BTreeSet<&str> = contract
        .items
        .iter()
        .flat_map(|i| i.requirements().iter().map(String::as_str))
        .collect();
    for r in requirements
        .iter()
        .filter(|r| r.priority == Priority::Must && !covered.contains(r.id.as_str()))
    {
        notes.push(format!(
            "{} is not covered by any contract item; its acceptance tests may be limited",
            r.id
        ));
    }
    Ok((contract, notes))
}
