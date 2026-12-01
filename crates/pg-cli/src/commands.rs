use std::io::Write;
use std::path::Path;

use anyhow::{bail, Context as _, Result};
use pg_core::config::CONFIG_TEMPLATE;
use pg_core::{CoreError, Pipeline, Run, RunId, StepRegistry};
use pg_sandbox::egress::{self, EgressPolicy};
use time::format_description::well_known::Rfc3339;

use crate::context::Context;

pub fn init(path: &Path, force: bool, out: &mut impl Write) -> Result<()> {
    if path.exists() && !force {
        bail!(
            "{} already exists; pass --force to overwrite it",
            path.display()
        );
    }
    std::fs::write(path, CONFIG_TEMPLATE).with_context(|| format!("writing {}", path.display()))?;
    writeln!(
        out,
        "Wrote {}. Set the provider models and API key variables, then commit it.",
        path.display()
    )?;
    Ok(())
}

fn parse_id(id: &str) -> Result<RunId> {
    id.parse()
        .with_context(|| format!("{id:?} is not a run id"))
}

pub async fn status(ctx: &Context, id: &str, json: bool, out: &mut impl Write) -> Result<()> {
    let run = ctx.store.load_run(parse_id(id)?).await?;
    if json {
        writeln!(out, "{}", serde_json::to_string_pretty(&run)?)?;
        return Ok(());
    }
    print_run(&run, out)
}

fn print_run(run: &Run, out: &mut impl Write) -> Result<()> {
    writeln!(out, "run      {}", run.id)?;
    writeln!(out, "status   {}", run.status)?;
    writeln!(out, "repo     {} @ {}", run.repo, run.base_ref)?;
    if let Some(spec) = &run.spec_id {
        writeln!(out, "spec     {spec}")?;
    }
    writeln!(
        out,
        "created  {}",
        run.created_at.format(&Rfc3339).unwrap_or_default()
    )?;
    writeln!(out, "cost     {}", run.cost.total)?;
    writeln!(out)?;
    writeln!(
        out,
        "{:<14} {:<18} {:>8} {:>10}",
        "STEP", "STATUS", "ATTEMPTS", "COST"
    )?;
    for step in &run.steps {
        let cost = run
            .cost
            .by_step
            .get(&step.kind)
            .copied()
            .unwrap_or_default();
        writeln!(
            out,
            "{:<14} {:<18} {:>8} {:>10}",
            step.kind,
            step.status,
            step.attempts,
            cost.to_string()
        )?;
        if let Some(err) = &step.error {
            writeln!(out, "               error: {err}")?;
        }
    }
    Ok(())
}

pub async fn resume(ctx: &Context, id: &str, out: &mut impl Write) -> Result<()> {
    // Step handlers are registered here as later phases add them.
    let registry = StepRegistry::new();
    let pipeline = Pipeline::new(
        ctx.store.clone(),
        registry,
        ctx.config.policy.budgets.clone(),
    );
    match pipeline.resume(parse_id(id)?).await {
        Ok(run) => print_run(&run, out),
        Err(CoreError::NoHandler(step)) => {
            bail!("this build of proofgate cannot execute the {step} step yet; the run is unchanged and can be resumed later")
        }
        Err(e) => Err(e.into()),
    }
}

pub async fn list(ctx: &Context, limit: u32, out: &mut impl Write) -> Result<()> {
    for (id, status, created) in ctx.store.list_runs(limit).await? {
        writeln!(out, "{id}  {status:<18} {created}")?;
    }
    Ok(())
}

pub async fn events(
    ctx: &Context,
    id: &str,
    json: bool,
    kind: Option<&str>,
    out: &mut impl Write,
) -> Result<()> {
    let id = parse_id(id)?;
    let events = match kind {
        Some(k) => ctx.store.events_of_kind(id, k).await?,
        None => ctx.store.events(id).await?,
    };
    if events.is_empty() {
        // Distinguish "no such run" from "no events of that kind".
        ctx.store.load_run(id).await?;
    }
    for e in events {
        if json {
            writeln!(out, "{}", serde_json::to_string(&e)?)?;
        } else {
            let payload = e.payload.to_string();
            let payload: String = payload.chars().take(160).collect();
            writeln!(
                out,
                "{:>5}  {}  {:<14} {:<18} {payload}",
                e.seq,
                e.created_at.format(&Rfc3339).unwrap_or_default(),
                e.step.map(|s| s.to_string()).unwrap_or_else(|| "-".into()),
                e.kind
            )?;
        }
    }
    Ok(())
}

pub async fn sandbox_proxy(listen: &str, allow: Vec<String>) -> Result<()> {
    let listener = tokio::net::TcpListener::bind(listen)
        .await
        .with_context(|| format!("binding {listen}"))?;
    egress::serve(listener, EgressPolicy::registries(allow)).await?;
    Ok(())
}
