//! The run model: one run turns one approved spec into one merge request.

use std::fmt;
use std::str::FromStr;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use time::OffsetDateTime;
use uuid::Uuid;

use crate::money::Usd;

/// Time-ordered (UUIDv7) so ids sort by creation in listings and logs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct RunId(Uuid);

impl RunId {
    pub fn new() -> Self {
        Self(Uuid::now_v7())
    }
}

impl Default for RunId {
    fn default() -> Self {
        Self::new()
    }
}

impl fmt::Display for RunId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

impl FromStr for RunId {
    type Err = uuid::Error;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Uuid::parse_str(s).map(Self)
    }
}

macro_rules! string_enum {
    ($(#[$meta:meta])* $name:ident { $($variant:ident => $text:literal),+ $(,)? }) => {
        $(#[$meta])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema)]
        #[serde(rename_all = "snake_case")]
        pub enum $name { $($variant),+ }

        impl $name {
            pub const ALL: &'static [$name] = &[$($name::$variant),+];
            pub fn as_str(self) -> &'static str {
                match self { $($name::$variant => $text),+ }
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(self.as_str())
            }
        }

        impl FromStr for $name {
            type Err = String;
            fn from_str(s: &str) -> Result<Self, Self::Err> {
                match s {
                    $($text => Ok($name::$variant),)+
                    other => Err(format!("unknown {} {other:?}", stringify!($name))),
                }
            }
        }
    };
}

string_enum! {
    /// Pipeline steps, in default execution order.
    StepKind {
        Ingest => "ingest",
        SpecApproval => "spec_approval",
        HiddenTests => "hidden_tests",
        Code => "code",
        Test => "test",
        CheatCheck => "cheat_check",
        Security => "security",
        // Risk comes before mutation and review because it decides their depth.
        Risk => "risk",
        Mutation => "mutation",
        Review => "review",
        OpenMr => "open_mr",
        Learn => "learn",
    }
}

string_enum! {
    StepStatus {
        Pending => "pending",
        Running => "running",
        WaitingForHuman => "waiting_for_human",
        Completed => "completed",
        Skipped => "skipped",
        Failed => "failed",
    }
}

string_enum! {
    RunStatus {
        Pending => "pending",
        Running => "running",
        WaitingForHuman => "waiting_for_human",
        Completed => "completed",
        Failed => "failed",
        BudgetExceeded => "budget_exceeded",
        Cancelled => "cancelled",
    }
}

impl StepStatus {
    /// The step needs no more work.
    pub fn is_done(self) -> bool {
        matches!(self, StepStatus::Completed | StepStatus::Skipped)
    }

    /// Allowed edges of the step state machine.
    ///
    /// `Running -> Pending` exists only for crash recovery: a step found running
    /// at startup was interrupted and is re-queued, which is why handlers must be
    /// idempotent. `Failed -> Pending` is an explicit retry.
    pub fn can_become(self, to: StepStatus) -> bool {
        use StepStatus::*;
        matches!(
            (self, to),
            (Pending, Running)
                | (Pending, Skipped)
                | (Running, Completed)
                | (Running, Skipped)
                | (Running, Failed)
                | (Running, WaitingForHuman)
                | (Running, Pending)
                | (WaitingForHuman, Completed)
                | (WaitingForHuman, Failed)
                | (Failed, Pending)
        )
    }
}

impl RunStatus {
    pub fn is_terminal(self) -> bool {
        matches!(self, RunStatus::Completed | RunStatus::Cancelled)
    }

    pub fn can_become(self, to: RunStatus) -> bool {
        use RunStatus::*;
        match (self, to) {
            (Completed | Cancelled, _) => false,
            (_, Cancelled) => true,
            (Pending, Running) => true,
            (Running, WaitingForHuman | Completed | Failed | BudgetExceeded) => true,
            (WaitingForHuman, Running | Failed) => true,
            // Resuming after a failure or after the budget was raised.
            (Failed | BudgetExceeded, Running) => true,
            _ => false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Step {
    pub kind: StepKind,
    pub status: StepStatus,
    pub attempts: u32,
    #[serde(with = "time::serde::rfc3339::option")]
    pub started_at: Option<OffsetDateTime>,
    #[serde(with = "time::serde::rfc3339::option")]
    pub finished_at: Option<OffsetDateTime>,
    /// Redacted handler output, kept so later steps and reports can read it.
    pub output: Option<serde_json::Value>,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Cost {
    pub total: Usd,
    pub by_step: std::collections::BTreeMap<StepKind, Usd>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Run {
    pub id: RunId,
    /// Path or URL of the repository the run works on.
    pub repo: String,
    pub base_ref: String,
    /// Hash of the frozen spec, set once the spec is approved.
    pub spec_id: Option<String>,
    pub status: RunStatus,
    /// Steps in execution order.
    pub steps: Vec<Step>,
    pub cost: Cost,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
}

impl Run {
    pub fn step(&self, kind: StepKind) -> Option<&Step> {
        self.steps.iter().find(|s| s.kind == kind)
    }

    /// The first step that still needs work.
    pub fn next_step(&self) -> Option<&Step> {
        self.steps.iter().find(|s| !s.status.is_done())
    }
}

/// Parameters for starting a run.
#[derive(Debug, Clone)]
pub struct NewRun {
    pub repo: String,
    pub base_ref: String,
    /// Defaults to every step in order.
    pub plan: Vec<StepKind>,
}

impl NewRun {
    pub fn new(repo: impl Into<String>, base_ref: impl Into<String>) -> Self {
        Self {
            repo: repo.into(),
            base_ref: base_ref.into(),
            plan: StepKind::ALL.to_vec(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_round_trip() {
        for kind in StepKind::ALL {
            assert_eq!(kind.as_str().parse::<StepKind>().unwrap(), *kind);
            let json = serde_json::to_string(kind).unwrap();
            assert_eq!(json, format!("\"{}\"", kind.as_str()));
        }
        for status in RunStatus::ALL {
            assert_eq!(status.as_str().parse::<RunStatus>().unwrap(), *status);
        }
    }

    #[test]
    fn completed_steps_are_final() {
        for to in StepStatus::ALL {
            assert!(!StepStatus::Completed.can_become(*to));
            assert!(!StepStatus::Skipped.can_become(*to));
        }
    }

    #[test]
    fn terminal_runs_never_change() {
        for to in RunStatus::ALL {
            assert!(!RunStatus::Completed.can_become(*to));
            assert!(!RunStatus::Cancelled.can_become(*to));
        }
    }

    #[test]
    fn a_waiting_step_cannot_be_rerun_without_a_human() {
        assert!(!StepStatus::WaitingForHuman.can_become(StepStatus::Running));
        assert!(!StepStatus::WaitingForHuman.can_become(StepStatus::Pending));
    }
}
