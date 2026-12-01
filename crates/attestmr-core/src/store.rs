//! Persistence for runs, steps and the append-only event log.
//!
//! One query path serves SQLite and Postgres through sqlx's `Any` driver, so the
//! two backends can't drift apart. Every state change writes its event in the
//! same transaction, which is what makes the event log a complete audit trail.

use std::path::Path;
use std::str::FromStr;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::any::{AnyPoolOptions, AnyRow};
use sqlx::{AnyPool, Row};
use time::format_description::well_known::Rfc3339;
use time::OffsetDateTime;

use crate::error::CoreError;
use crate::money::Usd;
use crate::redact::Redactor;
use crate::run::{Cost, NewRun, Run, RunId, RunStatus, Step, StepKind, StepStatus};

static SQLITE_MIGRATIONS: sqlx::migrate::Migrator = sqlx::migrate!("./migrations/sqlite");
static POSTGRES_MIGRATIONS: sqlx::migrate::Migrator = sqlx::migrate!("./migrations/postgres");

/// Event kinds written by attestmr-core. Other crates add their own kinds.
pub mod kinds {
    pub const RUN_CREATED: &str = "run.created";
    pub const RUN_TRANSITION: &str = "run.transition";
    pub const STEP_TRANSITION: &str = "step.transition";
    pub const STEP_INTERRUPTED: &str = "step.interrupted";
    pub const HUMAN_DECISION: &str = "human.decision";
    pub const LLM_USAGE: &str = "llm.usage";
    pub const BUDGET_EXCEEDED: &str = "budget.exceeded";
    pub const SPEC_FROZEN: &str = "spec.frozen";
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Event {
    pub seq: i64,
    pub run_id: RunId,
    pub step: Option<StepKind>,
    pub kind: String,
    pub payload: Value,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
}

/// Payload of an `llm.usage` event; also the source of truth for run cost.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UsageRecord {
    pub provider: String,
    pub model: String,
    pub role: String,
    pub input_tokens: u64,
    pub output_tokens: u64,
    #[serde(default)]
    pub cache_read_tokens: u64,
    #[serde(default)]
    pub cache_write_tokens: u64,
    pub cost: Usd,
}

/// Fields written alongside a step transition.
#[derive(Debug, Clone, Default)]
pub struct StepUpdate {
    pub output: Option<Value>,
    pub error: Option<String>,
    /// Extra event payload, e.g. why a human was needed.
    pub detail: Option<Value>,
}

#[derive(Debug, Clone)]
pub struct Store {
    pool: AnyPool,
    redactor: Redactor,
}

impl Store {
    /// Connects and applies migrations. Accepts `sqlite://` and `postgres://` URLs.
    pub async fn connect(url: &str, redactor: Redactor) -> Result<Self, CoreError> {
        sqlx::any::install_default_drivers();
        let is_sqlite = url.starts_with("sqlite:");
        let is_postgres = url.starts_with("postgres:") || url.starts_with("postgresql:");
        if !is_sqlite && !is_postgres {
            return Err(CoreError::UnsupportedDatabase(redactor.redact_str(url)));
        }
        let mut options = AnyPoolOptions::new();
        if is_sqlite {
            // One writer avoids SQLITE_BUSY between concurrent steps in a process;
            // foreign keys are off by default in SQLite and must be enabled per connection.
            options = options.max_connections(1).after_connect(|conn, _| {
                Box::pin(async move {
                    sqlx::query("PRAGMA foreign_keys = ON")
                        .execute(&mut *conn)
                        .await?;
                    sqlx::query("PRAGMA journal_mode = WAL")
                        .execute(&mut *conn)
                        .await?;
                    Ok(())
                })
            });
        }
        let pool = options.connect(url).await?;
        if is_sqlite {
            SQLITE_MIGRATIONS.run(&pool).await?;
        } else {
            POSTGRES_MIGRATIONS.run(&pool).await?;
        }
        Ok(Self { pool, redactor })
    }

    /// SQLite database inside the data directory, created if missing.
    pub async fn open_in(data_dir: &Path, redactor: Redactor) -> Result<Self, CoreError> {
        std::fs::create_dir_all(data_dir).map_err(|source| CoreError::Io {
            path: data_dir.to_owned(),
            source,
        })?;
        let path = data_dir.join("attestmr.db");
        Self::connect(&format!("sqlite://{}?mode=rwc", path.display()), redactor).await
    }

    pub fn redactor(&self) -> &Redactor {
        &self.redactor
    }

    pub async fn create_run(&self, new: NewRun) -> Result<Run, CoreError> {
        let id = RunId::new();
        let now = now();
        let mut tx = self.pool.begin().await?;
        sqlx::query(
            "INSERT INTO runs (id, repo, base_ref, spec_id, status, created_at, updated_at) \
             VALUES ($1, $2, $3, NULL, $4, $5, $5)",
        )
        .bind(id.to_string())
        .bind(&new.repo)
        .bind(&new.base_ref)
        .bind(RunStatus::Pending.as_str())
        .bind(fmt_time(now))
        .execute(&mut *tx)
        .await?;
        for (position, kind) in new.plan.iter().enumerate() {
            sqlx::query(
                "INSERT INTO steps (run_id, position, kind, status, attempts) VALUES ($1, $2, $3, $4, 0)",
            )
            .bind(id.to_string())
            .bind(position as i64)
            .bind(kind.as_str())
            .bind(StepStatus::Pending.as_str())
            .execute(&mut *tx)
            .await?;
        }
        let payload = serde_json::json!({
            "repo": new.repo,
            "base_ref": new.base_ref,
            "plan": new.plan,
        });
        insert_event(
            &mut tx,
            &self.redactor,
            id,
            None,
            kinds::RUN_CREATED,
            &payload,
            now,
        )
        .await?;
        tx.commit().await?;
        self.load_run(id).await
    }

    pub async fn load_run(&self, id: RunId) -> Result<Run, CoreError> {
        let row = sqlx::query(
            "SELECT id, repo, base_ref, spec_id, status, created_at FROM runs WHERE id = $1",
        )
        .bind(id.to_string())
        .fetch_optional(&self.pool)
        .await?
        .ok_or_else(|| CoreError::RunNotFound(id.to_string()))?;

        let step_rows = sqlx::query(
            "SELECT kind, status, attempts, started_at, finished_at, output, error \
             FROM steps WHERE run_id = $1 ORDER BY position",
        )
        .bind(id.to_string())
        .fetch_all(&self.pool)
        .await?;
        let steps = step_rows
            .iter()
            .map(step_from_row)
            .collect::<Result<_, _>>()?;

        Ok(Run {
            id,
            repo: row.try_get("repo")?,
            base_ref: row.try_get("base_ref")?,
            spec_id: row.try_get("spec_id")?,
            status: parse_enum(&row.try_get::<String, _>("status")?)?,
            steps,
            cost: self.cost(id).await?,
            created_at: parse_time(&row.try_get::<String, _>("created_at")?)?,
        })
    }

    /// Most recent runs first.
    /// Records a webhook delivery id; false when it was already handled.
    pub async fn claim_delivery(&self, id: &str) -> Result<bool, CoreError> {
        let done = sqlx::query(
            "INSERT INTO webhook_deliveries (id, received_at) VALUES ($1, $2) ON CONFLICT (id) DO NOTHING",
        )
        .bind(id)
        .bind(fmt_time(now()))
        .execute(&self.pool)
        .await?;
        Ok(done.rows_affected() == 1)
    }

    /// Forgets a delivery whose handling failed, so the forge's retry is processed.
    pub async fn release_delivery(&self, id: &str) -> Result<(), CoreError> {
        sqlx::query("DELETE FROM webhook_deliveries WHERE id = $1")
            .bind(id)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    pub async fn link_mr(
        &self,
        forge: &str,
        project: &str,
        number: u64,
        run: RunId,
    ) -> Result<(), CoreError> {
        sqlx::query(
            "INSERT INTO mr_links (forge, project, number, run_id) VALUES ($1, $2, $3, $4) \
             ON CONFLICT (forge, project, number) DO UPDATE SET run_id = excluded.run_id",
        )
        .bind(forge)
        // Forges treat project paths case-insensitively.
        .bind(project.to_lowercase())
        .bind(i64::try_from(number).unwrap_or(i64::MAX))
        .bind(run.to_string())
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub async fn run_for_mr(
        &self,
        forge: &str,
        project: &str,
        number: u64,
    ) -> Result<Option<RunId>, CoreError> {
        let row = sqlx::query(
            "SELECT run_id FROM mr_links WHERE forge = $1 AND project = $2 AND number = $3",
        )
        .bind(forge)
        .bind(project)
        .bind(i64::try_from(number).unwrap_or(i64::MAX))
        .fetch_optional(&self.pool)
        .await?;
        match row {
            Some(r) => Ok(Some(parse_id(&r.try_get::<String, _>("run_id")?)?)),
            None => Ok(None),
        }
    }

    pub async fn list_runs(
        &self,
        limit: u32,
    ) -> Result<Vec<(RunId, RunStatus, String)>, CoreError> {
        let rows = sqlx::query(
            "SELECT id, status, created_at FROM runs ORDER BY created_at DESC LIMIT $1",
        )
        .bind(i64::from(limit))
        .fetch_all(&self.pool)
        .await?;
        rows.iter()
            .map(|r| {
                Ok((
                    parse_id(&r.try_get::<String, _>("id")?)?,
                    parse_enum(&r.try_get::<String, _>("status")?)?,
                    r.try_get("created_at")?,
                ))
            })
            .collect()
    }

    /// Moves a step from `from` to `to`, failing if another process moved it first.
    pub async fn transition_step(
        &self,
        run: RunId,
        kind: StepKind,
        from: StepStatus,
        to: StepStatus,
        update: StepUpdate,
    ) -> Result<(), CoreError> {
        if !from.can_become(to) {
            return Err(CoreError::IllegalStepTransition {
                step: kind,
                from,
                to,
            });
        }
        let now = now();
        let ts = fmt_time(now);
        let output = update
            .output
            .as_ref()
            .map(|v| self.redactor.redact_json(v).to_string());
        let error = update.error.as_deref().map(|e| self.redactor.redact_str(e));
        let mut tx = self.pool.begin().await?;
        let started = to == StepStatus::Running;
        let finished = matches!(
            to,
            StepStatus::Completed | StepStatus::Skipped | StepStatus::Failed
        );
        let result = sqlx::query(
            "UPDATE steps SET status = $1, \
               attempts = attempts + $2, \
               started_at = CASE WHEN $3 = 1 THEN $4 ELSE started_at END, \
               finished_at = CASE WHEN $5 = 1 THEN $4 ELSE NULL END, \
               output = CASE WHEN $6 = 1 THEN $7 ELSE output END, \
               error = $8 \
             WHERE run_id = $9 AND kind = $10 AND status = $11",
        )
        .bind(to.as_str())
        .bind(i64::from(started))
        .bind(i64::from(started))
        .bind(&ts)
        .bind(i64::from(finished))
        .bind(i64::from(output.is_some()))
        .bind(output.clone())
        .bind(error.clone())
        .bind(run.to_string())
        .bind(kind.as_str())
        .bind(from.as_str())
        .execute(&mut *tx)
        .await?;
        if result.rows_affected() != 1 {
            let current = self.step_status_in(&mut tx, run, kind).await?;
            return Err(CoreError::IllegalStepTransition {
                step: kind,
                from: current,
                to,
            });
        }
        let mut payload = serde_json::json!({ "from": from, "to": to });
        if let Some(e) = &error {
            payload["error"] = Value::String(e.clone());
        }
        if let Some(d) = &update.detail {
            payload["detail"] = d.clone();
        }
        insert_event(
            &mut tx,
            &self.redactor,
            run,
            Some(kind),
            kinds::STEP_TRANSITION,
            &payload,
            now,
        )
        .await?;
        touch_run(&mut tx, run, &ts).await?;
        tx.commit().await?;
        Ok(())
    }

    pub async fn transition_run(
        &self,
        run: RunId,
        from: RunStatus,
        to: RunStatus,
        reason: Option<&str>,
    ) -> Result<(), CoreError> {
        if !from.can_become(to) {
            return Err(CoreError::IllegalRunTransition { from, to });
        }
        let now = now();
        let ts = fmt_time(now);
        let mut tx = self.pool.begin().await?;
        let result = sqlx::query(
            "UPDATE runs SET status = $1, updated_at = $2 WHERE id = $3 AND status = $4",
        )
        .bind(to.as_str())
        .bind(&ts)
        .bind(run.to_string())
        .bind(from.as_str())
        .execute(&mut *tx)
        .await?;
        if result.rows_affected() != 1 {
            let current: String = sqlx::query("SELECT status FROM runs WHERE id = $1")
                .bind(run.to_string())
                .fetch_optional(&mut *tx)
                .await?
                .ok_or_else(|| CoreError::RunNotFound(run.to_string()))?
                .try_get("status")?;
            return Err(CoreError::IllegalRunTransition {
                from: parse_enum(&current)?,
                to,
            });
        }
        let mut payload = serde_json::json!({ "from": from, "to": to });
        if let Some(r) = reason {
            payload["reason"] = Value::String(r.to_owned());
        }
        insert_event(
            &mut tx,
            &self.redactor,
            run,
            None,
            kinds::RUN_TRANSITION,
            &payload,
            now,
        )
        .await?;
        tx.commit().await?;
        Ok(())
    }

    /// Records the hash of the frozen spec. Only set once; later steps reference it.
    pub async fn freeze_spec(&self, run: RunId, spec_hash: &str) -> Result<(), CoreError> {
        let now = now();
        let mut tx = self.pool.begin().await?;
        let result = sqlx::query(
            "UPDATE runs SET spec_id = $1, updated_at = $2 WHERE id = $3 AND spec_id IS NULL",
        )
        .bind(spec_hash)
        .bind(fmt_time(now))
        .bind(run.to_string())
        .execute(&mut *tx)
        .await?;
        if result.rows_affected() != 1 {
            return Err(CoreError::Corrupt(format!(
                "run {run} already has a frozen spec or does not exist"
            )));
        }
        let payload = serde_json::json!({ "spec_id": spec_hash });
        insert_event(
            &mut tx,
            &self.redactor,
            run,
            Some(StepKind::SpecApproval),
            kinds::SPEC_FROZEN,
            &payload,
            now,
        )
        .await?;
        tx.commit().await?;
        Ok(())
    }

    /// Appends an event. The payload is redacted before it is written.
    pub async fn append_event(
        &self,
        run: RunId,
        step: Option<StepKind>,
        kind: &str,
        payload: &Value,
    ) -> Result<i64, CoreError> {
        let mut tx = self.pool.begin().await?;
        let seq = insert_event(&mut tx, &self.redactor, run, step, kind, payload, now()).await?;
        tx.commit().await?;
        Ok(seq)
    }

    pub async fn events(&self, run: RunId) -> Result<Vec<Event>, CoreError> {
        self.events_where(run, None).await
    }

    pub async fn events_of_kind(&self, run: RunId, kind: &str) -> Result<Vec<Event>, CoreError> {
        self.events_where(run, Some(kind)).await
    }

    async fn events_where(&self, run: RunId, kind: Option<&str>) -> Result<Vec<Event>, CoreError> {
        let rows = match kind {
            Some(k) => {
                sqlx::query(
                    "SELECT seq, run_id, step, kind, payload, created_at FROM events \
                     WHERE run_id = $1 AND kind = $2 ORDER BY seq",
                )
                .bind(run.to_string())
                .bind(k)
                .fetch_all(&self.pool)
                .await?
            }
            None => {
                sqlx::query(
                    "SELECT seq, run_id, step, kind, payload, created_at FROM events \
                     WHERE run_id = $1 ORDER BY seq",
                )
                .bind(run.to_string())
                .fetch_all(&self.pool)
                .await?
            }
        };
        rows.iter().map(event_from_row).collect()
    }

    /// Cost is derived from usage events rather than stored separately, so it
    /// survives crashes and can always be audited back to individual calls.
    pub async fn cost(&self, run: RunId) -> Result<Cost, CoreError> {
        let mut cost = Cost::default();
        for event in self.events_of_kind(run, kinds::LLM_USAGE).await? {
            let usage: UsageRecord = serde_json::from_value(event.payload)
                .map_err(|e| CoreError::Corrupt(format!("usage event {}: {e}", event.seq)))?;
            cost.total += usage.cost;
            if let Some(step) = event.step {
                *cost.by_step.entry(step).or_default() += usage.cost;
            }
        }
        Ok(cost)
    }

    async fn step_status_in(
        &self,
        tx: &mut sqlx::Transaction<'_, sqlx::Any>,
        run: RunId,
        kind: StepKind,
    ) -> Result<StepStatus, CoreError> {
        let row = sqlx::query("SELECT status FROM steps WHERE run_id = $1 AND kind = $2")
            .bind(run.to_string())
            .bind(kind.as_str())
            .fetch_optional(&mut **tx)
            .await?
            .ok_or_else(|| CoreError::Corrupt(format!("run {run} has no step {kind}")))?;
        parse_enum(&row.try_get::<String, _>("status")?)
    }

    #[cfg(test)]
    pub(crate) fn pool(&self) -> &AnyPool {
        &self.pool
    }
}

async fn insert_event(
    tx: &mut sqlx::Transaction<'_, sqlx::Any>,
    redactor: &Redactor,
    run: RunId,
    step: Option<StepKind>,
    kind: &str,
    payload: &Value,
    at: OffsetDateTime,
) -> Result<i64, CoreError> {
    let payload = redactor.redact_json(payload).to_string();
    let row = sqlx::query(
        "INSERT INTO events (run_id, step, kind, payload, created_at) VALUES ($1, $2, $3, $4, $5) RETURNING seq",
    )
    .bind(run.to_string())
    .bind(step.map(|s| s.as_str()))
    .bind(kind)
    .bind(payload)
    .bind(fmt_time(at))
    .fetch_one(&mut **tx)
    .await?;
    Ok(row.try_get("seq")?)
}

async fn touch_run(
    tx: &mut sqlx::Transaction<'_, sqlx::Any>,
    run: RunId,
    ts: &str,
) -> Result<(), CoreError> {
    sqlx::query("UPDATE runs SET updated_at = $1 WHERE id = $2")
        .bind(ts)
        .bind(run.to_string())
        .execute(&mut **tx)
        .await?;
    Ok(())
}

fn step_from_row(row: &AnyRow) -> Result<Step, CoreError> {
    let output: Option<String> = row.try_get("output")?;
    Ok(Step {
        kind: parse_enum(&row.try_get::<String, _>("kind")?)?,
        status: parse_enum(&row.try_get::<String, _>("status")?)?,
        attempts: u32::try_from(row.try_get::<i64, _>("attempts")?)
            .map_err(|e| CoreError::Corrupt(e.to_string()))?,
        started_at: row
            .try_get::<Option<String>, _>("started_at")?
            .as_deref()
            .map(parse_time)
            .transpose()?,
        finished_at: row
            .try_get::<Option<String>, _>("finished_at")?
            .as_deref()
            .map(parse_time)
            .transpose()?,
        output: output
            .map(|o| serde_json::from_str(&o).map_err(|e| CoreError::Corrupt(e.to_string())))
            .transpose()?,
        error: row.try_get("error")?,
    })
}

fn event_from_row(row: &AnyRow) -> Result<Event, CoreError> {
    let payload: String = row.try_get("payload")?;
    Ok(Event {
        seq: row.try_get("seq")?,
        run_id: parse_id(&row.try_get::<String, _>("run_id")?)?,
        step: row
            .try_get::<Option<String>, _>("step")?
            .as_deref()
            .map(parse_enum)
            .transpose()?,
        kind: row.try_get("kind")?,
        payload: serde_json::from_str(&payload).map_err(|e| CoreError::Corrupt(e.to_string()))?,
        created_at: parse_time(&row.try_get::<String, _>("created_at")?)?,
    })
}

fn parse_enum<T: FromStr<Err = String>>(s: &str) -> Result<T, CoreError> {
    s.parse().map_err(CoreError::Corrupt)
}

fn parse_id(s: &str) -> Result<RunId, CoreError> {
    s.parse()
        .map_err(|e: uuid::Error| CoreError::Corrupt(e.to_string()))
}

fn now() -> OffsetDateTime {
    OffsetDateTime::now_utc()
}

fn fmt_time(t: OffsetDateTime) -> String {
    // RFC 3339 in UTC sorts lexically, which the run listing relies on.
    t.format(&Rfc3339).unwrap_or_default()
}

fn parse_time(s: &str) -> Result<OffsetDateTime, CoreError> {
    OffsetDateTime::parse(s, &Rfc3339)
        .map_err(|e| CoreError::Corrupt(format!("timestamp {s:?}: {e}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    pub(crate) async fn sqlite() -> Store {
        // A unique shared-cache name keeps parallel tests apart while letting the
        // pool's connections see the same in-memory database.
        let url = format!(
            "sqlite:file:{}?mode=memory&cache=shared",
            uuid::Uuid::new_v4()
        );
        Store::connect(&url, Redactor::new()).await.unwrap()
    }

    #[tokio::test]
    async fn create_and_load_run() {
        let store = sqlite().await;
        let run = store
            .create_run(NewRun::new("/repo", "main"))
            .await
            .unwrap();
        assert_eq!(run.status, RunStatus::Pending);
        assert_eq!(run.steps.len(), StepKind::ALL.len());
        assert_eq!(run.steps[0].kind, StepKind::Ingest);
        let loaded = store.load_run(run.id).await.unwrap();
        assert_eq!(loaded, run);
    }

    #[tokio::test]
    async fn stale_transitions_are_rejected() {
        let store = sqlite().await;
        let run = store
            .create_run(NewRun::new("/repo", "main"))
            .await
            .unwrap();
        store
            .transition_step(
                run.id,
                StepKind::Ingest,
                StepStatus::Pending,
                StepStatus::Running,
                StepUpdate::default(),
            )
            .await
            .unwrap();
        // A second driver that still believes the step is pending must lose.
        let err = store
            .transition_step(
                run.id,
                StepKind::Ingest,
                StepStatus::Pending,
                StepStatus::Running,
                StepUpdate::default(),
            )
            .await
            .unwrap_err();
        assert!(
            matches!(
                err,
                CoreError::IllegalStepTransition {
                    from: StepStatus::Running,
                    ..
                }
            ),
            "{err}"
        );
    }

    #[tokio::test]
    async fn events_are_append_only() {
        let store = sqlite().await;
        let run = store
            .create_run(NewRun::new("/repo", "main"))
            .await
            .unwrap();
        let update = sqlx::query("UPDATE events SET kind = 'x'")
            .execute(store.pool())
            .await;
        assert!(update.is_err());
        let delete = sqlx::query("DELETE FROM events")
            .execute(store.pool())
            .await;
        assert!(delete.is_err());
        assert_eq!(store.events(run.id).await.unwrap().len(), 1);
    }

    #[tokio::test]
    async fn event_payloads_are_redacted() {
        let redactor = Redactor::new();
        redactor.register("super-secret-value-123");
        let url = format!(
            "sqlite:file:{}?mode=memory&cache=shared",
            uuid::Uuid::new_v4()
        );
        let store = Store::connect(&url, redactor).await.unwrap();
        let run = store
            .create_run(NewRun::new("/repo", "main"))
            .await
            .unwrap();
        store
            .append_event(
                run.id,
                None,
                "test",
                &serde_json::json!({"msg": "key is super-secret-value-123", "token": "abc"}),
            )
            .await
            .unwrap();
        let raw: Vec<String> = sqlx::query("SELECT payload FROM events")
            .fetch_all(store.pool())
            .await
            .unwrap()
            .iter()
            .map(|r| r.try_get("payload").unwrap())
            .collect();
        assert!(
            raw.iter()
                .all(|p| !p.contains("super-secret") && !p.contains("\"abc\"")),
            "{raw:?}"
        );
    }

    #[tokio::test]
    async fn cost_is_summed_from_usage_events() {
        let store = sqlite().await;
        let run = store
            .create_run(NewRun::new("/repo", "main"))
            .await
            .unwrap();
        for (step, dollars) in [
            (StepKind::Code, 0.25),
            (StepKind::Code, 0.5),
            (StepKind::Review, 1.0),
        ] {
            let usage = UsageRecord {
                provider: "p".into(),
                model: "m".into(),
                role: "coder".into(),
                input_tokens: 1,
                output_tokens: 1,
                cache_read_tokens: 0,
                cache_write_tokens: 0,
                cost: Usd::from_dollars(dollars),
            };
            store
                .append_event(
                    run.id,
                    Some(step),
                    kinds::LLM_USAGE,
                    &serde_json::to_value(usage).unwrap(),
                )
                .await
                .unwrap();
        }
        let cost = store.load_run(run.id).await.unwrap().cost;
        assert_eq!(cost.total, Usd::from_dollars(1.75));
        assert_eq!(cost.by_step[&StepKind::Code], Usd::from_dollars(0.75));
    }

    /// Runs the same checks against Postgres when a URL is provided, e.g.
    /// `ATTESTMR_TEST_POSTGRES_URL=postgres://postgres:pw@localhost/attestmr_test`.
    #[tokio::test]
    async fn postgres_backend_when_configured() {
        let Ok(url) = std::env::var("ATTESTMR_TEST_POSTGRES_URL") else {
            eprintln!("skipping: ATTESTMR_TEST_POSTGRES_URL not set");
            return;
        };
        let store = Store::connect(&url, Redactor::new()).await.unwrap();
        let run = store
            .create_run(NewRun::new("/repo", "main"))
            .await
            .unwrap();
        store
            .transition_step(
                run.id,
                StepKind::Ingest,
                StepStatus::Pending,
                StepStatus::Running,
                StepUpdate::default(),
            )
            .await
            .unwrap();
        let loaded = store.load_run(run.id).await.unwrap();
        assert_eq!(loaded.steps[0].status, StepStatus::Running);
        assert_eq!(loaded.steps[0].attempts, 1);
        assert!(sqlx::query("DELETE FROM events")
            .execute(store.pool())
            .await
            .is_err());
    }

    #[tokio::test]
    async fn deliveries_are_claimed_once_and_mrs_link_to_runs() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open_in(dir.path(), Redactor::new()).await.unwrap();
        assert!(store.claim_delivery("d-1").await.unwrap());
        assert!(!store.claim_delivery("d-1").await.unwrap());
        let run = store
            .create_run(NewRun {
                repo: "r".into(),
                base_ref: "main".into(),
                plan: vec![StepKind::Ingest],
            })
            .await
            .unwrap();
        assert_eq!(
            store.run_for_mr("github", "acme/shop", 7).await.unwrap(),
            None
        );
        store
            .link_mr("github", "acme/shop", 7, run.id)
            .await
            .unwrap();
        assert_eq!(
            store.run_for_mr("github", "acme/shop", 7).await.unwrap(),
            Some(run.id)
        );
        assert_eq!(
            store.run_for_mr("gitlab", "acme/shop", 7).await.unwrap(),
            None
        );
    }
}
