//! The pipeline state machine.
//!
//! The driver keeps no state of its own between steps: each iteration reloads
//! the run from the store and acts on the first unfinished step. That makes
//! "resume after a crash" the same code path as normal execution. A step found
//! `running` at startup was interrupted, so it is re-queued and executed again;
//! handlers must therefore be idempotent.

use std::collections::BTreeMap;
use std::sync::Arc;

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::config::BudgetConfig;
use crate::error::CoreError;
use crate::ledger::{BudgetExceeded, CostLedger, LedgerError};
use crate::run::{NewRun, Run, RunId, RunStatus, StepKind, StepStatus};
use crate::store::{kinds, StepUpdate, Store};

/// What a handler reports when it finishes normally.
#[derive(Debug, Clone, PartialEq)]
pub enum StepOutcome {
    Completed(Value),
    Skipped {
        reason: String,
    },
    /// Park the run until a person decides, e.g. spec approval.
    WaitForHuman {
        reason: String,
        detail: Value,
    },
}

#[derive(Debug, thiserror::Error)]
pub enum StepError {
    #[error(transparent)]
    Budget(#[from] BudgetExceeded),
    #[error("{0}")]
    Failed(String),
    #[error(transparent)]
    Core(#[from] CoreError),
}

impl From<LedgerError> for StepError {
    fn from(e: LedgerError) -> Self {
        match e {
            LedgerError::Budget(b) => StepError::Budget(b),
            LedgerError::Store(c) => StepError::Core(c),
        }
    }
}

/// Everything a handler may use. Handlers get the run as loaded at step start.
#[derive(Debug, Clone)]
pub struct StepContext {
    pub run: Run,
    pub step: StepKind,
    /// 1 on first execution; higher after a crash or retry.
    pub attempt: u32,
    pub store: Store,
    pub ledger: CostLedger,
}

#[async_trait]
pub trait StepHandler: Send + Sync {
    async fn run(&self, ctx: &StepContext) -> Result<StepOutcome, StepError>;
}

#[derive(Clone, Default)]
pub struct StepRegistry {
    handlers: BTreeMap<StepKind, Arc<dyn StepHandler>>,
}

impl StepRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn register(&mut self, kind: StepKind, handler: Arc<dyn StepHandler>) -> &mut Self {
        self.handlers.insert(kind, handler);
        self
    }

    pub fn get(&self, kind: StepKind) -> Option<Arc<dyn StepHandler>> {
        self.handlers.get(&kind).cloned()
    }
}

impl std::fmt::Debug for StepRegistry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_set().entries(self.handlers.keys()).finish()
    }
}

/// A person's answer to a step that is waiting for one.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HumanDecision {
    /// Forge username or local user that decided.
    pub actor: String,
    pub approved: bool,
    #[serde(default)]
    pub note: Option<String>,
    /// Becomes the step's output when approved.
    #[serde(default)]
    pub output: Option<Value>,
}

#[derive(Debug, Clone)]
pub struct Pipeline {
    store: Store,
    registry: StepRegistry,
    budget: BudgetConfig,
}

impl Pipeline {
    pub fn new(store: Store, registry: StepRegistry, budget: BudgetConfig) -> Self {
        Self {
            store,
            registry,
            budget,
        }
    }

    pub fn store(&self) -> &Store {
        &self.store
    }

    pub async fn start(&self, new: NewRun) -> Result<Run, CoreError> {
        let run = self.store.create_run(new).await?;
        self.drive(run.id).await
    }

    /// Executes steps until the run finishes, fails, or needs a human.
    pub async fn drive(&self, id: RunId) -> Result<Run, CoreError> {
        loop {
            let run = self.store.load_run(id).await?;
            match run.status {
                RunStatus::Pending => {
                    self.store
                        .transition_run(id, RunStatus::Pending, RunStatus::Running, None)
                        .await?;
                    continue;
                }
                RunStatus::Running => {}
                _ => return Ok(run),
            }

            let Some(step) = run.next_step().cloned() else {
                self.store
                    .transition_run(id, RunStatus::Running, RunStatus::Completed, None)
                    .await?;
                continue;
            };

            match step.status {
                StepStatus::Running => {
                    // Only reachable after a crash: nothing else leaves a step running
                    // between iterations.
                    self.store
                        .append_event(
                            id,
                            Some(step.kind),
                            kinds::STEP_INTERRUPTED,
                            &serde_json::json!({ "attempts": step.attempts }),
                        )
                        .await?;
                    self.store
                        .transition_step(
                            id,
                            step.kind,
                            StepStatus::Running,
                            StepStatus::Pending,
                            StepUpdate::default(),
                        )
                        .await?;
                }
                StepStatus::WaitingForHuman => {
                    self.store
                        .transition_run(
                            id,
                            RunStatus::Running,
                            RunStatus::WaitingForHuman,
                            Some(step.kind.as_str()),
                        )
                        .await?;
                }
                StepStatus::Failed => {
                    self.store
                        .transition_run(
                            id,
                            RunStatus::Running,
                            RunStatus::Failed,
                            step.error.as_deref(),
                        )
                        .await?;
                }
                StepStatus::Pending => self.execute(run, step.kind, step.attempts + 1).await?,
                StepStatus::Completed | StepStatus::Skipped => {
                    return Err(CoreError::Corrupt(format!(
                        "next_step returned finished step {}",
                        step.kind
                    )));
                }
            }
        }
    }

    async fn execute(&self, run: Run, kind: StepKind, attempt: u32) -> Result<(), CoreError> {
        // Checked before marking the step running, so a build without the handler
        // leaves the run untouched and a later build can pick it up.
        let handler = self.registry.get(kind).ok_or(CoreError::NoHandler(kind))?;
        let id = run.id;
        self.store
            .transition_step(
                id,
                kind,
                StepStatus::Pending,
                StepStatus::Running,
                StepUpdate::default(),
            )
            .await?;
        let ledger = CostLedger::load(self.store.clone(), id, self.budget.clone()).await?;
        let ctx = StepContext {
            run,
            step: kind,
            attempt,
            store: self.store.clone(),
            ledger,
        };
        tracing::info!(run = %id, step = %kind, attempt, "step started");

        match handler.run(&ctx).await {
            Ok(StepOutcome::Completed(output)) => {
                self.store
                    .transition_step(
                        id,
                        kind,
                        StepStatus::Running,
                        StepStatus::Completed,
                        StepUpdate {
                            output: Some(output),
                            ..StepUpdate::default()
                        },
                    )
                    .await
            }
            Ok(StepOutcome::Skipped { reason }) => {
                self.store
                    .transition_step(
                        id,
                        kind,
                        StepStatus::Running,
                        StepStatus::Skipped,
                        StepUpdate {
                            detail: Some(serde_json::json!({ "reason": reason })),
                            ..StepUpdate::default()
                        },
                    )
                    .await
            }
            Ok(StepOutcome::WaitForHuman { reason, detail }) => {
                self.store
                    .transition_step(
                        id,
                        kind,
                        StepStatus::Running,
                        StepStatus::WaitingForHuman,
                        StepUpdate {
                            detail: Some(serde_json::json!({ "reason": reason, "detail": detail })),
                            ..StepUpdate::default()
                        },
                    )
                    .await
                // The next loop iteration parks the run.
            }
            Err(StepError::Budget(exceeded)) => {
                let payload = serde_json::to_value(&exceeded).unwrap_or(Value::Null);
                self.store
                    .append_event(id, Some(kind), kinds::BUDGET_EXCEEDED, &payload)
                    .await?;
                self.store
                    .transition_step(
                        id,
                        kind,
                        StepStatus::Running,
                        StepStatus::Failed,
                        StepUpdate {
                            error: Some(exceeded.to_string()),
                            ..StepUpdate::default()
                        },
                    )
                    .await?;
                self.store
                    .transition_run(
                        id,
                        RunStatus::Running,
                        RunStatus::BudgetExceeded,
                        Some(&exceeded.to_string()),
                    )
                    .await
            }
            Err(e) => {
                tracing::warn!(run = %id, step = %kind, error = %e, "step failed");
                self.store
                    .transition_step(
                        id,
                        kind,
                        StepStatus::Running,
                        StepStatus::Failed,
                        StepUpdate {
                            error: Some(e.to_string()),
                            ..StepUpdate::default()
                        },
                    )
                    .await
                // The next loop iteration fails the run.
            }
        }
    }

    /// Continues a run after a crash, a failure, or a budget increase.
    pub async fn resume(&self, id: RunId) -> Result<Run, CoreError> {
        let run = self.store.load_run(id).await?;
        match run.status {
            RunStatus::Pending | RunStatus::Running | RunStatus::WaitingForHuman => {}
            RunStatus::Failed | RunStatus::BudgetExceeded => {
                if run.status == RunStatus::BudgetExceeded {
                    self.ensure_budget_raised(id).await?;
                }
                if let Some(failed) = run.steps.iter().find(|s| s.status == StepStatus::Failed) {
                    self.store
                        .transition_step(
                            id,
                            failed.kind,
                            StepStatus::Failed,
                            StepStatus::Pending,
                            StepUpdate::default(),
                        )
                        .await?;
                }
                self.store
                    .transition_run(id, run.status, RunStatus::Running, Some("resumed"))
                    .await?;
            }
            RunStatus::Completed | RunStatus::Cancelled => {
                return Err(CoreError::NotResumable(run.status))
            }
        }
        self.drive(id).await
    }

    /// A run stopped by its budget only continues once the limit it hit was
    /// raised; otherwise resuming would just spend up to the same wall again.
    async fn ensure_budget_raised(&self, id: RunId) -> Result<(), CoreError> {
        let events = self
            .store
            .events_of_kind(id, kinds::BUDGET_EXCEEDED)
            .await?;
        let Some(last) = events.last() else {
            return Ok(());
        };
        let hit: BudgetExceeded = serde_json::from_value(last.payload.clone())
            .map_err(|e| CoreError::Corrupt(format!("budget event {}: {e}", last.seq)))?;
        let ledger = CostLedger::load(self.store.clone(), id, self.budget.clone()).await?;
        match ledger.limit(hit.scope) {
            Some(now) if now <= hit.limit => Err(CoreError::Config(format!(
                "cannot resume: the {:?} budget is still {now} (spent {}); raise [policy.budgets] first",
                hit.scope,
                ledger.spent().total
            ))),
            _ => Ok(()),
        }
    }

    /// Records a human decision on a waiting step and continues if approved.
    pub async fn decide(
        &self,
        id: RunId,
        kind: StepKind,
        decision: HumanDecision,
    ) -> Result<Run, CoreError> {
        let run = self.store.load_run(id).await?;
        let step = run
            .step(kind)
            .ok_or_else(|| CoreError::Corrupt(format!("run {id} has no step {kind}")))?;
        if step.status != StepStatus::WaitingForHuman {
            return Err(CoreError::NotWaitingForHuman(kind));
        }
        let payload =
            serde_json::to_value(&decision).map_err(|e| CoreError::Corrupt(e.to_string()))?;
        self.store
            .append_event(id, Some(kind), kinds::HUMAN_DECISION, &payload)
            .await?;
        if decision.approved {
            let output = decision
                .output
                .unwrap_or_else(|| serde_json::json!({ "approved_by": decision.actor }));
            self.store
                .transition_step(
                    id,
                    kind,
                    StepStatus::WaitingForHuman,
                    StepStatus::Completed,
                    StepUpdate {
                        output: Some(output),
                        ..StepUpdate::default()
                    },
                )
                .await?;
        } else {
            self.store
                .transition_step(
                    id,
                    kind,
                    StepStatus::WaitingForHuman,
                    StepStatus::Failed,
                    StepUpdate {
                        error: Some(format!(
                            "rejected by {}{}",
                            decision.actor,
                            decision.note.map(|n| format!(": {n}")).unwrap_or_default()
                        )),
                        ..StepUpdate::default()
                    },
                )
                .await?;
        }
        if run.status == RunStatus::WaitingForHuman {
            self.store
                .transition_run(
                    id,
                    RunStatus::WaitingForHuman,
                    RunStatus::Running,
                    Some("human decision"),
                )
                .await?;
        }
        self.drive(id).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::money::Usd;
    use crate::redact::Redactor;
    use crate::store::UsageRecord;
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::sync::Mutex;
    use std::time::Duration;

    /// Counts executions per step. One step can be told to hang on its first
    /// execution, either before or after doing its work, to simulate the
    /// process dying at that point.
    #[derive(Default)]
    struct Recorder {
        counts: Mutex<BTreeMap<StepKind, u32>>,
        hang: Mutex<Option<(StepKind, bool)>>,
        /// Fired when a step starts hanging, so the test kills the driver at
        /// exactly that point rather than after a guessed delay.
        hung: tokio::sync::Notify,
    }

    /// Runs `fut` until it finishes (Some) or the recorder reports a hang (None).
    async fn until_hung<F: std::future::Future>(rec: &Recorder, fut: F) -> Option<F::Output> {
        let raced = async {
            tokio::select! {
                out = fut => Some(out),
                _ = rec.hung.notified() => None,
            }
        };
        tokio::time::timeout(Duration::from_secs(30), raced)
            .await
            .expect("neither finished nor hung within 30 s")
    }

    impl Recorder {
        fn count(&self, kind: StepKind) -> u32 {
            self.counts.lock().unwrap().get(&kind).copied().unwrap_or(0)
        }
    }

    struct Fake {
        kind: StepKind,
        rec: Arc<Recorder>,
    }

    #[async_trait]
    impl StepHandler for Fake {
        async fn run(&self, ctx: &StepContext) -> Result<StepOutcome, StepError> {
            let hang = *self.rec.hang.lock().unwrap();
            let hang_here = hang.filter(|(k, _)| *k == self.kind);
            if let Some((_, after_work)) = hang_here {
                if !after_work {
                    *self.rec.hang.lock().unwrap() = None;
                    self.rec.hung.notify_one();
                    std::future::pending::<()>().await;
                }
            }
            *self
                .rec
                .counts
                .lock()
                .unwrap()
                .entry(self.kind)
                .or_default() += 1;
            if let Some((_, true)) = hang_here {
                *self.rec.hang.lock().unwrap() = None;
                self.rec.hung.notify_one();
                std::future::pending::<()>().await;
            }
            if self.kind == StepKind::SpecApproval {
                return Ok(StepOutcome::WaitForHuman {
                    reason: "spec needs approval".into(),
                    detail: Value::Null,
                });
            }
            Ok(StepOutcome::Completed(
                serde_json::json!({ "step": ctx.step, "attempt": ctx.attempt }),
            ))
        }
    }

    fn registry(rec: &Arc<Recorder>) -> StepRegistry {
        let mut reg = StepRegistry::new();
        for kind in StepKind::ALL {
            reg.register(
                *kind,
                Arc::new(Fake {
                    kind: *kind,
                    rec: rec.clone(),
                }),
            );
        }
        reg
    }

    async fn file_store(dir: &tempfile::TempDir) -> Store {
        Store::open_in(dir.path(), Redactor::new()).await.unwrap()
    }

    fn approve() -> HumanDecision {
        HumanDecision {
            actor: "alice".into(),
            approved: true,
            note: None,
            output: None,
        }
    }

    /// Drives a run to completion, approving the spec when asked.
    async fn finish(pipeline: &Pipeline, id: RunId) -> Run {
        let mut run = pipeline.resume(id).await.unwrap();
        if run.status == RunStatus::WaitingForHuman {
            run = pipeline
                .decide(id, StepKind::SpecApproval, approve())
                .await
                .unwrap();
        }
        run
    }

    #[tokio::test]
    async fn happy_path_parks_for_approval_then_completes() {
        let dir = tempfile::tempdir().unwrap();
        let rec = Arc::new(Recorder::default());
        let pipeline = Pipeline::new(
            file_store(&dir).await,
            registry(&rec),
            BudgetConfig::default(),
        );
        let run = pipeline.start(NewRun::new("/r", "main")).await.unwrap();
        assert_eq!(run.status, RunStatus::WaitingForHuman);
        assert_eq!(
            run.step(StepKind::SpecApproval).unwrap().status,
            StepStatus::WaitingForHuman
        );
        assert_eq!(rec.count(StepKind::HiddenTests), 0);

        // Resuming a parked run must not skip the human.
        let still = pipeline.resume(run.id).await.unwrap();
        assert_eq!(still.status, RunStatus::WaitingForHuman);

        let done = pipeline
            .decide(run.id, StepKind::SpecApproval, approve())
            .await
            .unwrap();
        assert_eq!(done.status, RunStatus::Completed);
        assert!(done.steps.iter().all(|s| s.status == StepStatus::Completed));
        for kind in StepKind::ALL {
            assert_eq!(rec.count(*kind), 1, "{kind}");
        }
        let decisions = pipeline
            .store()
            .events_of_kind(run.id, kinds::HUMAN_DECISION)
            .await
            .unwrap();
        assert_eq!(decisions[0].payload["actor"], "alice");
    }

    #[tokio::test]
    async fn rejection_fails_the_run() {
        let dir = tempfile::tempdir().unwrap();
        let rec = Arc::new(Recorder::default());
        let pipeline = Pipeline::new(
            file_store(&dir).await,
            registry(&rec),
            BudgetConfig::default(),
        );
        let run = pipeline.start(NewRun::new("/r", "main")).await.unwrap();
        let decision = HumanDecision {
            approved: false,
            note: Some("REQ-002 is wrong".into()),
            ..approve()
        };
        let run = pipeline
            .decide(run.id, StepKind::SpecApproval, decision)
            .await
            .unwrap();
        assert_eq!(run.status, RunStatus::Failed);
        assert_eq!(rec.count(StepKind::Code), 0);
    }

    /// For every step, kill the driver while that step runs (both before and
    /// after the handler did its work), reopen the database as a new process
    /// would, and resume.
    #[tokio::test]
    async fn resume_after_crash_at_every_step() {
        for kind in StepKind::ALL {
            for after_work in [false, true] {
                let dir = tempfile::tempdir().unwrap();
                let rec = Arc::new(Recorder::default());
                *rec.hang.lock().unwrap() = Some((*kind, after_work));

                let id = {
                    let store = file_store(&dir).await;
                    let pipeline =
                        Pipeline::new(store.clone(), registry(&rec), BudgetConfig::default());
                    let run = store.create_run(NewRun::new("/r", "main")).await.unwrap();
                    let mut first = until_hung(&rec, pipeline.drive(run.id)).await;
                    if let Some(Ok(parked)) = &first {
                        // The run reached spec approval before the crash step.
                        assert_eq!(parked.status, RunStatus::WaitingForHuman, "{kind}");
                        first = until_hung(
                            &rec,
                            pipeline.decide(run.id, StepKind::SpecApproval, approve()),
                        )
                        .await;
                    }
                    assert!(first.is_none(), "driver should have hung at {kind}");
                    let crashed = store.load_run(run.id).await.unwrap();
                    assert_eq!(
                        crashed.step(*kind).unwrap().status,
                        StepStatus::Running,
                        "{kind}"
                    );
                    run.id
                };

                // New "process": fresh connection, same database file.
                let pipeline = Pipeline::new(
                    file_store(&dir).await,
                    registry(&rec),
                    BudgetConfig::default(),
                );
                let run = finish(&pipeline, id).await;
                assert_eq!(
                    run.status,
                    RunStatus::Completed,
                    "crash at {kind}, after_work={after_work}"
                );
                for other in StepKind::ALL {
                    let expected = if other == kind && after_work { 2 } else { 1 };
                    assert_eq!(
                        rec.count(*other),
                        expected,
                        "crash at {kind}: {other} ran wrong number of times"
                    );
                }
                let step = run.step(*kind).unwrap();
                assert_eq!(step.attempts, 2, "{kind}");
                if *kind != StepKind::SpecApproval {
                    assert_eq!(step.output.as_ref().unwrap()["attempt"], 2);
                }
                let interrupted = pipeline
                    .store()
                    .events_of_kind(id, kinds::STEP_INTERRUPTED)
                    .await
                    .unwrap();
                assert_eq!(interrupted.len(), 1);
                assert_eq!(interrupted[0].step, Some(*kind));
            }
        }
    }

    #[tokio::test]
    async fn missing_handler_leaves_run_resumable() {
        let dir = tempfile::tempdir().unwrap();
        let rec = Arc::new(Recorder::default());
        let store = file_store(&dir).await;
        let mut partial = StepRegistry::new();
        partial.register(
            StepKind::Ingest,
            Arc::new(Fake {
                kind: StepKind::Ingest,
                rec: rec.clone(),
            }),
        );
        let pipeline = Pipeline::new(store.clone(), partial, BudgetConfig::default());
        let err = pipeline.start(NewRun::new("/r", "main")).await.unwrap_err();
        assert!(matches!(err, CoreError::NoHandler(StepKind::SpecApproval)));

        let id = store.list_runs(1).await.unwrap()[0].0;
        let full = Pipeline::new(store, registry(&rec), BudgetConfig::default());
        assert_eq!(finish(&full, id).await.status, RunStatus::Completed);
        assert_eq!(rec.count(StepKind::Ingest), 1);
    }

    /// Spends 0.4 per call until the ledger refuses.
    struct Spender {
        calls: AtomicU32,
    }

    #[async_trait]
    impl StepHandler for Spender {
        async fn run(&self, ctx: &StepContext) -> Result<StepOutcome, StepError> {
            for _ in 0..3 {
                let estimate = Usd::from_dollars(0.4);
                ctx.ledger.check(ctx.step, estimate)?;
                self.calls.fetch_add(1, Ordering::SeqCst);
                let usage = UsageRecord {
                    provider: "fake".into(),
                    model: "m".into(),
                    role: "coder".into(),
                    input_tokens: 100,
                    output_tokens: 100,
                    cache_read_tokens: 0,
                    cache_write_tokens: 0,
                    cost: estimate,
                };
                ctx.ledger.record(ctx.step, &usage).await?;
            }
            Ok(StepOutcome::Completed(Value::Null))
        }
    }

    #[tokio::test]
    async fn budget_stops_the_run_cleanly_and_resume_needs_more_budget() {
        let dir = tempfile::tempdir().unwrap();
        let rec = Arc::new(Recorder::default());
        let store = file_store(&dir).await;
        let mut reg = registry(&rec);
        let spender = Arc::new(Spender {
            calls: AtomicU32::new(0),
        });
        reg.register(StepKind::Code, spender.clone());
        let budget = BudgetConfig {
            max_usd_per_run: Some(Usd::from_dollars(1.0)),
            max_usd_per_step: BTreeMap::new(),
        };
        let pipeline = Pipeline::new(store.clone(), reg.clone(), budget);
        let run = pipeline.start(NewRun::new("/r", "main")).await.unwrap();
        let run = pipeline
            .decide(run.id, StepKind::SpecApproval, approve())
            .await
            .unwrap();

        assert_eq!(run.status, RunStatus::BudgetExceeded);
        assert_eq!(
            spender.calls.load(Ordering::SeqCst),
            2,
            "third call would cross $1.00"
        );
        assert_eq!(run.cost.total, Usd::from_dollars(0.8));
        assert_eq!(run.step(StepKind::Code).unwrap().status, StepStatus::Failed);
        assert_eq!(rec.count(StepKind::Test), 0, "later steps must not run");
        let exceeded = store
            .events_of_kind(run.id, kinds::BUDGET_EXCEEDED)
            .await
            .unwrap();
        assert_eq!(exceeded.len(), 1);

        // Same budget: refuse to resume rather than loop.
        let same = Pipeline::new(store.clone(), reg.clone(), pipeline.budget.clone());
        assert!(same.resume(run.id).await.is_err());

        let raised = BudgetConfig {
            max_usd_per_run: Some(Usd::from_dollars(5.0)),
            max_usd_per_step: BTreeMap::new(),
        };
        let more = Pipeline::new(store, reg, raised);
        let run = more.resume(run.id).await.unwrap();
        assert_eq!(run.status, RunStatus::Completed);
        assert_eq!(run.cost.total, Usd::from_dollars(0.8 + 1.2));
    }
}
