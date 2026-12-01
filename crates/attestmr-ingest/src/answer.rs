//! Answering an open question regenerates only the affected requirement.

use attestmr_core::Role;
use attestmr_llm::{
    complete_structured, untrusted_block, CompletionRequest, LlmProvider, DATA_POLICY,
};
use attestmr_spec::{Answer, Criterion, OpenQuestion, Priority, Spec};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::document::Document;
use crate::error::IngestError;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct RevisedRequirement {
    pub title_en: String,
    #[serde(default)]
    pub title_bn: Option<String>,
    /// In the language of the source text.
    pub statement: String,
    pub acceptance_criteria: Vec<Criterion>,
    pub priority: Priority,
    /// Ambiguities that remain after the answer. Do not repeat answered questions.
    #[serde(default)]
    pub new_open_questions: Vec<String>,
}

const SYSTEM: &str = "You revise one software requirement after a stakeholder answered one of its open questions. \
Keep everything the answer does not change. Write the statement in the language of the source passages. \
Add new open questions only for ambiguity that remains; never guess.";

/// Records the answer and asks the model to revise the requirement. The id,
/// sources and earlier answers are kept; the spec must not be frozen yet.
pub async fn answer_question(
    spec: &mut Spec,
    documents: &[Document],
    requirement_id: &str,
    question_id: Option<&str>,
    answer: &str,
    by: &str,
    provider: &dyn LlmProvider,
) -> Result<(), IngestError> {
    let bilingual = spec.bilingual;
    let requirement = spec
        .requirement_mut(requirement_id)
        .ok_or_else(|| IngestError::Extraction(format!("no requirement {requirement_id}")))?;
    let question = match question_id {
        Some(q) => requirement.open_questions.iter_mut().find(|oq| oq.id == q),
        None => requirement
            .open_questions
            .iter_mut()
            .find(|oq| oq.answer.is_none()),
    }
    .ok_or_else(|| {
        IngestError::Extraction(format!("{requirement_id} has no such open question"))
    })?;
    question.answer = Some(Answer {
        text: answer.to_owned(),
        by: by.to_owned(),
    });

    let sources: String = requirement
        .source_refs
        .iter()
        .filter_map(|r| {
            let doc = documents.iter().find(|d| d.name == r.document)?;
            Some(format!(
                "[{} block {}] {}\n",
                r.document,
                r.block,
                doc.blocks.get(r.block)?.text
            ))
        })
        .collect();
    let qa: String = requirement
        .open_questions
        .iter()
        .filter_map(|q| {
            q.answer
                .as_ref()
                .map(|a| format!("Q: {}\nA: {}\n", q.text, a.text))
        })
        .collect();
    let current = serde_json::json!({
        "title_en": requirement.title_en,
        "title_bn": requirement.title_bn,
        "statement": requirement.statement,
        "acceptance_criteria": requirement.acceptance_criteria,
        "priority": requirement.priority,
    });
    let titles = if bilingual {
        "Give both title_en and title_bn."
    } else {
        "Leave title_bn empty."
    };
    let user = format!(
        "Source passages:\n{}\n\nCurrent requirement:\n{}\n\nQuestions and answers from the approver:\n{}",
        untrusted_block("source documents", &sources),
        untrusted_block("current requirement", &current.to_string()),
        untrusted_block("approver answers", &qa),
    );
    let req = CompletionRequest::new(Role::Triage)
        .system(format!("{SYSTEM} {titles}\n\n{DATA_POLICY}"))
        .user(user);
    let revised = complete_structured::<RevisedRequirement>(provider, req)
        .await
        .map_err(|e| IngestError::Extraction(e.to_string()))?
        .value;

    requirement.title_en = revised.title_en;
    requirement.title_bn = if bilingual {
        revised.title_bn.filter(|t| !t.trim().is_empty())
    } else {
        None
    };
    requirement.statement = revised.statement;
    requirement.acceptance_criteria = revised.acceptance_criteria;
    requirement.priority = revised.priority;
    let mut next = requirement.open_questions.len() + 1;
    for text in revised.new_open_questions {
        let duplicate = requirement
            .open_questions
            .iter()
            .any(|q| q.text.trim().eq_ignore_ascii_case(text.trim()));
        if !duplicate {
            requirement.open_questions.push(OpenQuestion {
                id: format!("Q{next}"),
                text,
                answer: None,
            });
            next += 1;
        }
    }
    let note = format!(
        "{requirement_id} was revised after an answer; the interface contract was not regenerated"
    );
    if !spec.notes.contains(&note) {
        spec.notes.push(note);
    }
    Ok(())
}
