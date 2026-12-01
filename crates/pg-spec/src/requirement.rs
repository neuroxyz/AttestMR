//! Requirements as the approver sees them and the rest of the pipeline uses them.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// Where a statement came from: document, enclosing heading and block index.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct SourceRef {
    pub document: String,
    pub heading: String,
    /// Index of the block (paragraph, list item, ...) within the parsed document.
    pub block: usize,
}

/// One Given/When/Then acceptance criterion.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Criterion {
    pub given: String,
    pub when: String,
    pub then: String,
}

#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum Priority {
    Must,
    Should,
    Could,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SourceLanguage {
    En,
    Bn,
    Mixed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Answer {
    pub text: String,
    pub by: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OpenQuestion {
    /// `Q1`, `Q2`, ... within the requirement.
    pub id: String,
    pub text: String,
    pub answer: Option<Answer>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Requirement {
    /// `REQ-001`, ... assigned by source position, so re-runs keep them.
    pub id: String,
    pub title_en: String,
    /// Present when the spec is bilingual.
    pub title_bn: Option<String>,
    /// In the language of the source; never silently translated.
    pub statement: String,
    pub acceptance_criteria: Vec<Criterion>,
    pub priority: Priority,
    pub source_refs: Vec<SourceRef>,
    /// Language of the cited source text; the other-language title is a model translation.
    pub source_language: SourceLanguage,
    pub open_questions: Vec<OpenQuestion>,
}

impl Requirement {
    pub fn unanswered(&self) -> impl Iterator<Item = &OpenQuestion> {
        self.open_questions.iter().filter(|q| q.answer.is_none())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Contradiction {
    pub description: String,
    pub refs: Vec<SourceRef>,
    /// Requirements affected by it, if any were extracted.
    pub requirements: Vec<String>,
}

/// A requirement kept out of the spec, with the reason; shown to the approver.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Quarantined {
    pub title: String,
    pub statement: String,
    pub cited: Vec<String>,
    pub reason: String,
}

/// A flagged passage, copied from ingestion for display at approval time.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FlagRecord {
    pub document: String,
    pub block: usize,
    pub kind: String,
    pub excerpt: String,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SourceDocument {
    pub name: String,
    pub sha256: String,
    pub language: String,
}
