//! Specs: requirements, interface contracts, approval and (later) hidden
//! acceptance tests.

pub mod commands;
pub mod contract;
pub mod diff;
pub mod hidden;
pub mod native;
pub mod render;
pub mod requirement;
pub mod spec;

pub use commands::{parse_comment, Command};
pub use contract::{validate_contract, ContractItem, InterfaceContract};
pub use requirement::{
    Answer, Contradiction, Criterion, FlagRecord, OpenQuestion, Priority, Quarantined, Requirement,
    SourceDocument, SourceLanguage, SourceRef,
};
pub use spec::{approve, Approval, Spec, SpecDir, SpecError};
