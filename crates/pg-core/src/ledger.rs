//! Spend tracking and budget enforcement for one run.
//!
//! Spend is persisted as `llm.usage` events before it is counted, so a crash
//! can never make a resumed run forget money it already spent.

use std::sync::{Arc, Mutex, PoisonError};

use serde::{Deserialize, Serialize};

use crate::config::BudgetConfig;
use crate::error::CoreError;
use crate::money::Usd;
use crate::run::{Cost, RunId, StepKind};
use crate::store::{kinds, Store, UsageRecord};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "scope", content = "step")]
pub enum BudgetScope {
    Run,
    Step(StepKind),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, thiserror::Error)]
#[error("{scope:?} budget of {limit} exhausted: spent {spent}, next call needs up to {requested}")]
pub struct BudgetExceeded {
    pub scope: BudgetScope,
    pub limit: Usd,
    pub spent: Usd,
    pub requested: Usd,
}

#[derive(Debug, thiserror::Error)]
pub enum LedgerError {
    #[error(transparent)]
    Budget(#[from] BudgetExceeded),
    #[error(transparent)]
    Store(#[from] CoreError),
}

#[derive(Debug, Clone)]
pub struct CostLedger {
    store: Store,
    run: RunId,
    budget: BudgetConfig,
    spent: Arc<Mutex<Cost>>,
}

impl CostLedger {
    /// Rebuilds the spent amount from the event log.
    pub async fn load(store: Store, run: RunId, budget: BudgetConfig) -> Result<Self, CoreError> {
        let spent = store.cost(run).await?;
        Ok(Self {
            store,
            run,
            budget,
            spent: Arc::new(Mutex::new(spent)),
        })
    }

    /// The limit currently configured for `scope`.
    pub fn limit(&self, scope: BudgetScope) -> Option<Usd> {
        match scope {
            BudgetScope::Run => self.budget.max_usd_per_run,
            BudgetScope::Step(step) => self.budget.max_usd_per_step.get(&step).copied(),
        }
    }

    pub fn spent(&self) -> Cost {
        self.spent
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// Refuses a call whose worst-case cost would cross a limit. Checking before
    /// the call, with the caller's upper estimate, is what keeps spend under the
    /// limit instead of discovering the overrun afterwards.
    pub fn check(&self, step: StepKind, estimate: Usd) -> Result<(), BudgetExceeded> {
        let spent = self.spent();
        if let Some(limit) = self.budget.max_usd_per_run {
            if spent.total + estimate > limit {
                return Err(BudgetExceeded {
                    scope: BudgetScope::Run,
                    limit,
                    spent: spent.total,
                    requested: estimate,
                });
            }
        }
        if let Some(limit) = self.budget.max_usd_per_step.get(&step).copied() {
            let step_spent = spent.by_step.get(&step).copied().unwrap_or_default();
            if step_spent + estimate > limit {
                return Err(BudgetExceeded {
                    scope: BudgetScope::Step(step),
                    limit,
                    spent: step_spent,
                    requested: estimate,
                });
            }
        }
        Ok(())
    }

    /// Persists a completed call's usage, then counts it.
    pub async fn record(&self, step: StepKind, usage: &UsageRecord) -> Result<(), LedgerError> {
        let payload = serde_json::to_value(usage).map_err(|e| CoreError::Corrupt(e.to_string()))?;
        self.store
            .append_event(self.run, Some(step), kinds::LLM_USAGE, &payload)
            .await?;
        let mut spent = self.spent.lock().unwrap_or_else(PoisonError::into_inner);
        spent.total += usage.cost;
        *spent.by_step.entry(step).or_default() += usage.cost;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::redact::Redactor;
    use crate::run::NewRun;
    use std::collections::BTreeMap;

    fn usage(dollars: f64) -> UsageRecord {
        UsageRecord {
            provider: "p".into(),
            model: "m".into(),
            role: "coder".into(),
            input_tokens: 10,
            output_tokens: 10,
            cache_read_tokens: 0,
            cache_write_tokens: 0,
            cost: Usd::from_dollars(dollars),
        }
    }

    async fn ledger(budget: BudgetConfig) -> (Store, RunId, CostLedger) {
        let url = format!(
            "sqlite:file:{}?mode=memory&cache=shared",
            uuid::Uuid::new_v4()
        );
        let store = Store::connect(&url, Redactor::new()).await.unwrap();
        let run = store
            .create_run(NewRun::new("/r", "main"))
            .await
            .unwrap()
            .id;
        let ledger = CostLedger::load(store.clone(), run, budget).await.unwrap();
        (store, run, ledger)
    }

    #[tokio::test]
    async fn run_budget_blocks_calls_that_would_cross_it() {
        let (_, _, ledger) = ledger(BudgetConfig {
            max_usd_per_run: Some(Usd::from_dollars(1.0)),
            max_usd_per_step: BTreeMap::new(),
        })
        .await;
        ledger.record(StepKind::Code, &usage(0.75)).await.unwrap();
        assert!(ledger
            .check(StepKind::Code, Usd::from_dollars(0.25))
            .is_ok());
        let err = ledger
            .check(StepKind::Review, Usd::from_dollars(0.30))
            .unwrap_err();
        assert_eq!(err.scope, BudgetScope::Run);
        assert_eq!(err.spent, Usd::from_dollars(0.75));
    }

    #[tokio::test]
    async fn step_budget_is_separate_from_run_budget() {
        let (_, _, ledger) = ledger(BudgetConfig {
            max_usd_per_run: Some(Usd::from_dollars(10.0)),
            max_usd_per_step: BTreeMap::from([(StepKind::Review, Usd::from_dollars(0.5))]),
        })
        .await;
        ledger.record(StepKind::Review, &usage(0.5)).await.unwrap();
        let err = ledger
            .check(StepKind::Review, Usd::from_dollars(0.01))
            .unwrap_err();
        assert_eq!(err.scope, BudgetScope::Step(StepKind::Review));
        assert!(ledger.check(StepKind::Code, Usd::from_dollars(1.0)).is_ok());
    }

    #[tokio::test]
    async fn spend_survives_reload() {
        let budget = BudgetConfig {
            max_usd_per_run: Some(Usd::from_dollars(1.0)),
            max_usd_per_step: BTreeMap::new(),
        };
        let (store, run, ledger) = ledger(budget.clone()).await;
        ledger.record(StepKind::Code, &usage(0.9)).await.unwrap();
        drop(ledger);
        let reloaded = CostLedger::load(store, run, budget).await.unwrap();
        assert_eq!(reloaded.spent().total, Usd::from_dollars(0.9));
        assert!(reloaded
            .check(StepKind::Code, Usd::from_dollars(0.2))
            .is_err());
    }
}
