//! Specs: requirements, interface contracts and hidden acceptance tests.

pub mod requirement;

pub use requirement::{
    Answer, Contradiction, Criterion, FlagRecord, OpenQuestion, Priority, Quarantined, Requirement,
    SourceDocument, SourceLanguage, SourceRef,
};
