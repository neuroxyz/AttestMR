//! Run model, configuration, pipeline state machine and event log.

pub mod config;
pub mod config_doc;
pub mod error;
pub mod estimate;
pub mod languages;
pub mod ledger;
pub mod models;
pub mod money;
pub mod paths;
pub mod pipeline;
pub mod privacy;
pub mod redact;
pub mod run;
pub mod store;
pub mod unicode;

pub use config::{Config, Role};
pub use error::CoreError;
pub use ledger::{BudgetExceeded, CostLedger};
pub use money::Usd;
pub use paths::RunFiles;
pub use pipeline::{
    HumanDecision, Pipeline, StepContext, StepError, StepHandler, StepOutcome, StepRegistry,
};
pub use redact::Redactor;
pub use run::{NewRun, Run, RunId, RunStatus, Step, StepKind, StepStatus};
pub use store::{Event, Store, UsageRecord};
