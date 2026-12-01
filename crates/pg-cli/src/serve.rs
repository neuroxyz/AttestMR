//! `proofgate serve`: the webhook server wired to the same code paths as the
//! CLI commands. Long work runs in background tasks so webhooks return fast.

use std::sync::Arc;

use anyhow::{Context as _, Result};
use async_trait::async_trait;
use pg_core::RunId;
use pg_server::{CommandSink, ForgeEvent, ReportSource};
use pg_spec::Command;

use crate::commands;
use crate::context::Context;

pub struct CliSink {
    pub ctx: Arc<Context>,
}

const CLOSED_EVENT: &str = "forge.closed";

impl CliSink {
    fn spawn_resume(&self, run: RunId) {
        let ctx = self.ctx.clone();
        tokio::spawn(async move {
            let mut out = Vec::new();
            if let Err(e) = commands::resume(&ctx, &run.to_string(), &mut out).await {
                tracing::warn!(%run, error = %e, "resume after webhook");
            }
        });
    }

    fn spawn_refresh(&self, run: RunId) {
        let ctx = self.ctx.clone();
        tokio::spawn(async move {
            let result = async {
                let services = ctx.services().await?;
                let open_mr = services.open_mr.context("no [forge] configured")?;
                pg_forge::step::refresh_mr(open_mr, &ctx.store, run).await?;
                anyhow::Ok(())
            }
            .await;
            if let Err(e) = result {
                tracing::warn!(%run, error = %e, "refreshing the merge request");
            }
        });
    }
}

#[async_trait]
impl CommandSink for CliSink {
    async fn handle(&self, event: ForgeEvent) -> Result<(), String> {
        let store = &self.ctx.store;
        match event {
            ForgeEvent::Comment {
                forge,
                project,
                mr,
                author,
                body,
            } => {
                let Some(run) = store
                    .run_for_mr(&forge, &project, mr)
                    .await
                    .map_err(|e| e.to_string())?
                else {
                    tracing::info!(%forge, %project, mr, "command on a merge request ProofGate did not open; ignored");
                    return Ok(());
                };
                let mut out = Vec::new();
                // Same permission checks as `proofgate comment`.
                commands::comment(&self.ctx, &run.to_string(), &author, &body, &mut out)
                    .await
                    .map_err(|e| e.to_string())?;
                tracing::info!(%run, %author, result = %String::from_utf8_lossy(&out).trim(), "applied comment commands");
                let cmds: Vec<Command> = pg_spec::parse_comment(&body)
                    .into_iter()
                    .filter_map(Result::ok)
                    .collect();
                if cmds
                    .iter()
                    .any(|c| matches!(c, Command::Dismiss { .. } | Command::Accept { .. }))
                {
                    self.spawn_refresh(run);
                }
                if cmds.iter().any(|c| {
                    matches!(
                        c,
                        Command::Run | Command::Approve { .. } | Command::Answer { .. }
                    )
                }) {
                    self.spawn_resume(run);
                }
                Ok(())
            }
            ForgeEvent::Labeled {
                forge, project, mr, ..
            } => {
                match store
                    .run_for_mr(&forge, &project, mr)
                    .await
                    .map_err(|e| e.to_string())?
                {
                    Some(run) => self.spawn_resume(run),
                    None => {
                        tracing::info!(%forge, %project, mr, "run label on a merge request without a run; start one with `proofgate ingest` in CI")
                    }
                }
                Ok(())
            }
            ForgeEvent::Closed {
                forge,
                project,
                mr,
                merged,
            } => {
                if let Some(run) = store
                    .run_for_mr(&forge, &project, mr)
                    .await
                    .map_err(|e| e.to_string())?
                {
                    store
                        .append_event(
                            run,
                            None,
                            CLOSED_EVENT,
                            &serde_json::json!({ "merged": merged }),
                        )
                        .await
                        .map_err(|e| e.to_string())?;
                }
                Ok(())
            }
        }
    }
}

pub struct CliReports {
    pub ctx: Arc<Context>,
}

#[async_trait]
impl ReportSource for CliReports {
    async fn report(&self, run: RunId) -> Result<serde_json::Value, String> {
        let loaded = self
            .ctx
            .store
            .load_run(run)
            .await
            .map_err(|e| e.to_string())?;
        let r = pg_forge::step::local_report(
            &self.ctx.store,
            &self.ctx.data_dir,
            &loaded,
            &self.ctx.config,
        )
        .await
        .map_err(|e| e.to_string())?;
        Ok(
            serde_json::json!({ "markdown": self.ctx.redactor.redact_str(&r.markdown), "ready": r.ready(), "blocking": r.blocking }),
        )
    }
}

fn secret(name: Option<&str>, ctx: &Context) -> Option<Vec<u8>> {
    let v = std::env::var(name?).ok().filter(|v| !v.is_empty())?;
    ctx.redactor.register(v.clone());
    Some(v.into_bytes())
}

pub async fn serve(ctx: Context, listen: &str) -> Result<()> {
    let ctx = Arc::new(ctx);
    let forge = ctx.config.forge.clone();
    let hook_secret = secret(
        forge.as_ref().and_then(|f| f.webhook_secret_env.as_deref()),
        &ctx,
    );
    let kind = forge.as_ref().map(|f| f.kind);
    let api_token = std::env::var("PROOFGATE_API_TOKEN")
        .ok()
        .filter(|t| !t.is_empty());
    if let Some(t) = &api_token {
        ctx.redactor.register(t.clone());
    }
    if hook_secret.is_none() {
        tracing::warn!(
            "no webhook secret configured ([forge] webhook_secret_env); webhooks will be refused"
        );
    }
    let state = pg_server::ServerState {
        store: ctx.store.clone(),
        data_dir: ctx.data_dir.clone(),
        github_secret: hook_secret
            .clone()
            .filter(|_| kind == Some(pg_core::config::ForgeKind::Github)),
        gitlab_secret: hook_secret.filter(|_| kind == Some(pg_core::config::ForgeKind::Gitlab)),
        bot_username: forge.as_ref().and_then(|f| f.bot_username.clone()),
        api_token,
        sink: Arc::new(CliSink { ctx: ctx.clone() }),
        reports: Some(Arc::new(CliReports { ctx: ctx.clone() })),
        metrics: pg_server::Metrics::default(),
    };
    let listener = tokio::net::TcpListener::bind(listen)
        .await
        .with_context(|| format!("binding {listen}"))?;
    tracing::info!(%listen, "serving webhooks");
    axum::serve(listener, pg_server::router(Arc::new(state))).await?;
    Ok(())
}
