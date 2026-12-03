//! Forge events from webhooks (`attestmr serve`) and CI jobs
//! (`attestmr ci-event`), applied through the same code paths as the CLI.

use std::path::PathBuf;
use std::sync::Arc;

use anyhow::{bail, Context as _, Result};
use async_trait::async_trait;
use attestmr_core::RunId;
use attestmr_server::{CommandSink, ForgeEvent, ReportSource};
use attestmr_spec::Command;

use crate::commands;
use crate::context::Context;

use attestmr_learn::capture::CLOSED_EVENT;

/// How follow-up work runs: in the background for the server, which must
/// answer webhooks quickly, and inline for CI, whose job must not end first.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Background,
    Inline,
}

/// Starting a run from an MR (CI only): which documents and repository.
pub struct Starter {
    pub documents: Vec<PathBuf>,
    pub repo: PathBuf,
    pub lang: String,
}

pub struct Handler {
    pub ctx: Arc<Context>,
    pub mode: Mode,
    pub starter: Option<Starter>,
}

/// People who may trigger paid work or approve: the configured approvers.
/// Whether `who` opened the merge request. An author the forge did not
/// report matches nobody.
fn is_author(who: &str, opened_by: &str) -> bool {
    !opened_by.is_empty() && opened_by.eq_ignore_ascii_case(who)
}

fn may_run(ctx: &Context, author: &str) -> bool {
    ctx.config
        .policy
        .spec_approvers
        .iter()
        .chain(&ctx.config.policy.required_approvers)
        .any(|a| a.trim_start_matches('@').eq_ignore_ascii_case(author))
}

async fn resume(ctx: Arc<Context>, run: RunId) -> Result<()> {
    let mut out = Vec::new();
    // Nobody can answer a prompt here; the ledger still stops the run at the budget.
    match commands::resume(&ctx, &run.to_string(), true, &mut out).await {
        Ok(()) => Ok(()),
        // A finished run has nothing to resume; that is not an error for a trigger.
        Err(e)
            if matches!(
                e.downcast_ref::<attestmr_core::CoreError>(),
                Some(attestmr_core::CoreError::NotResumable(_))
            ) =>
        {
            tracing::info!(%run, "run already finished");
            Ok(())
        }
        Err(e) => Err(e),
    }
}

async fn refresh(ctx: Arc<Context>, run: RunId) -> Result<()> {
    let services = ctx.services().await?;
    let open_mr = services.open_mr.context("no [forge] configured")?;
    attestmr_forge::step::refresh_mr(open_mr, &ctx.store, run).await?;
    Ok(())
}

/// Proposes the hidden tests as a permanent suite, when configured.
async fn publish(ctx: Arc<Context>, run: RunId) -> Result<()> {
    if !ctx.config.policy.hidden_tests.publish_after_approval {
        return Ok(());
    }
    let services = ctx.services().await?;
    let open_mr = services.open_mr.context("no [forge] configured")?;
    if let Some(mr) =
        attestmr_forge::step::publish_acceptance_suite(&open_mr, &ctx.store, run).await?
    {
        tracing::info!(%run, url = %mr.url, "acceptance tests proposed");
    }
    Ok(())
}

/// What the triggering event says about the change, for when the forge
/// cannot be asked (CI with the change already checked out).
pub struct Fallback {
    pub head_sha: String,
    pub base_ref: String,
    pub title: String,
    pub description: String,
}

/// One review at a time per merge request: two pushes in quick succession
/// share a checkout and its refs.
static REVIEW_LOCKS: std::sync::LazyLock<
    std::sync::Mutex<std::collections::HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
> = std::sync::LazyLock::new(Default::default);

fn git_ok(repo: &std::path::Path, args: &[&str]) -> bool {
    std::process::Command::new("git")
        .current_dir(repo)
        .args(args)
        .output()
        .is_ok_and(|o| o.status.success())
}

/// Fetches the merge request through the forge and reviews it.
async fn review_job(
    ctx: Arc<Context>,
    repo: PathBuf,
    forge_name: String,
    project: String,
    mr: u64,
    fallback: Option<Fallback>,
    only_author: Option<String>,
) -> Result<()> {
    let key = format!("{forge_name}/{project}!{mr}");
    let lock = REVIEW_LOCKS
        .lock()
        .map_err(|_| anyhow::anyhow!("review lock poisoned"))?
        .entry(key)
        .or_default()
        .clone();
    let _held = lock.lock().await;
    let services = ctx.services().await?;
    let open_mr = services
        .open_mr
        .context("review mode needs a [forge] section")?;
    let mref = attestmr_forge::MrRef {
        number: mr,
        url: String::new(),
        node_id: None,
    };
    let fetched = open_mr.forge.fetch_change(&repo, &mref).await;
    if let Some(who) = &only_author {
        let opened_by = fetched.as_ref().map(|i| i.author.as_str()).unwrap_or("");
        if !is_author(who, opened_by) {
            tracing::warn!(%who, mr, "refused /attestmr review: not an approver and not the merge request's author");
            return Ok(());
        }
    }
    let (head, base, title, description) = match fetched {
        Ok(info) => {
            let (head, base) = attestmr_forge::change_refs(mr);
            (head, base, info.title, info.description)
        }
        // In CI the change is usually checked out already.
        Err(e) => match fallback {
            Some(f)
                if !f.head_sha.is_empty()
                    && git_ok(
                        &repo,
                        &["cat-file", "-e", &format!("{}^{{commit}}", f.head_sha)],
                    ) =>
            {
                tracing::info!(error = %e, "reviewing the checked-out commit");
                let remote = format!("origin/{}", f.base_ref);
                let base = if git_ok(&repo, &["rev-parse", "--verify", "--quiet", &remote]) {
                    remote
                } else {
                    f.base_ref
                };
                (f.head_sha, base, f.title, f.description)
            }
            _ => return Err(e).context("fetching the merge request"),
        },
    };
    let mut out = Vec::new();
    let result = commands::review(
        &ctx,
        commands::ReviewArgs {
            repo,
            base,
            head,
            title,
            description,
            mr: Some(mr),
            check: false,
        },
        &mut out,
    )
    .await;
    tracing::info!(mr, output = %String::from_utf8_lossy(&out).lines().next().unwrap_or(""), "reviewed");
    result.map(|_| ())
}

impl Handler {
    /// Reviews a merge request in CI's checkout, or, for the webhook server,
    /// in a checkout of its own under the data directory.
    async fn review(
        &self,
        forge: String,
        project: String,
        mr: u64,
        fallback: Option<Fallback>,
        only_author: Option<String>,
    ) -> Result<()> {
        let repo = match &self.starter {
            Some(st) => st.repo.clone(),
            None => {
                let name: String = format!("{forge}-{project}")
                    .chars()
                    .map(|c| {
                        if c.is_ascii_alphanumeric() || c == '-' {
                            c
                        } else {
                            '_'
                        }
                    })
                    .collect();
                let dir = self.ctx.data_dir.join("checkouts").join(name);
                if !dir.join(".git").exists() {
                    std::fs::create_dir_all(&dir)?;
                    if !git_ok(&dir, &["init", "-q"]) {
                        bail!("cannot create a checkout in {}", dir.display());
                    }
                }
                dir
            }
        };
        let job = review_job(
            self.ctx.clone(),
            repo,
            forge,
            project,
            mr,
            fallback,
            only_author,
        );
        match self.mode {
            Mode::Inline => job.await,
            Mode::Background => {
                tokio::spawn(async move {
                    if let Err(e) = job.await {
                        tracing::warn!(mr, error = %e, "review after a forge event");
                    }
                });
                Ok(())
            }
        }
    }

    async fn follow_up<F>(&self, what: &'static str, run: RunId, work: F) -> Result<()>
    where
        F: std::future::Future<Output = Result<()>> + Send + 'static,
    {
        match self.mode {
            Mode::Inline => work.await,
            Mode::Background => {
                tokio::spawn(async move {
                    if let Err(e) = work.await {
                        tracing::warn!(%run, error = %e, "{what} after a forge event");
                    }
                });
                Ok(())
            }
        }
    }

    async fn start(&self, forge: &str, project: &str, mr: u64, base: &str) -> Result<()> {
        let Some(st) = &self.starter else {
            tracing::info!(%forge, %project, mr, "no run for this merge request; start one with `attestmr ingest` or `ci-event --documents`");
            return Ok(());
        };
        if st.documents.is_empty() {
            bail!("no documents to start a run from (pass --documents)");
        }
        let mut out = Vec::new();
        let base = (!base.is_empty()).then(|| base.to_owned());
        let run =
            commands::ingest(&self.ctx, &st.documents, &st.repo, base, &st.lang, &mut out).await?;
        // Commands on the triggering merge request (approve, answer) reach this run.
        self.ctx.store.link_mr(forge, project, mr, run).await?;
        tracing::info!(%run, output = %String::from_utf8_lossy(&out).trim(), "started a run");
        Ok(())
    }

    pub async fn apply(&self, event: ForgeEvent) -> Result<()> {
        let store = &self.ctx.store;
        match event {
            ForgeEvent::Comment {
                forge,
                project,
                mr,
                author,
                body,
            } => {
                let cmds: Vec<Command> = attestmr_spec::parse_comment(&body)
                    .into_iter()
                    .filter_map(Result::ok)
                    .collect();
                let wants_run = cmds.iter().any(|c| matches!(c, Command::Run));
                if cmds.iter().any(|c| matches!(c, Command::Review)) {
                    // Approvers may ask on any merge request; anyone else
                    // only on their own, which the forge confirms.
                    let only_author = (!may_run(&self.ctx, &author)).then(|| author.clone());
                    return self.review(forge, project, mr, None, only_author).await;
                }
                if wants_run && !may_run(&self.ctx, &author) {
                    tracing::warn!(%author, "refused /attestmr run: not in [policy] spec_approvers or required_approvers");
                    return Ok(());
                }
                let Some(run) = store.run_for_mr(&forge, &project, mr).await? else {
                    if wants_run {
                        return self.start(&forge, &project, mr, "").await;
                    }
                    tracing::info!(%forge, %project, mr, "command on a merge request without a run; ignored");
                    return Ok(());
                };
                let mut out = Vec::new();
                // Same permission checks as `attestmr comment`.
                commands::comment(&self.ctx, &run.to_string(), &author, &body, &mut out).await?;
                tracing::info!(%run, %author, result = %String::from_utf8_lossy(&out).trim(), "applied comment commands");
                if cmds
                    .iter()
                    .any(|c| matches!(c, Command::Dismiss { .. } | Command::Accept { .. }))
                {
                    self.follow_up(
                        "refreshing the merge request",
                        run,
                        refresh(self.ctx.clone(), run),
                    )
                    .await?;
                }
                if cmds.iter().any(|c| {
                    matches!(
                        c,
                        Command::Run | Command::Approve { .. } | Command::Answer { .. }
                    )
                }) {
                    self.follow_up("resuming the run", run, resume(self.ctx.clone(), run))
                        .await?;
                }
                Ok(())
            }
            // Adding a label needs write access on both forges, so it is trusted like a maintainer.
            ForgeEvent::Labeled {
                forge,
                project,
                mr,
                base_ref,
                ..
            } => match store.run_for_mr(&forge, &project, mr).await? {
                Some(run) => {
                    self.follow_up("resuming the run", run, resume(self.ctx.clone(), run))
                        .await
                }
                None => self.start(&forge, &project, mr, &base_ref).await,
            },
            ForgeEvent::Updated {
                forge,
                project,
                mr,
                head_ref,
                base_ref,
                title,
                description,
                draft,
                head_sha,
            } => {
                let policy = &self.ctx.config.policy.review;
                if !policy.review_merge_requests || (draft && !policy.review_drafts) {
                    return Ok(());
                }
                // AttestMR's own merge requests are checked by their run.
                if let Some(run) = store.run_for_mr(&forge, &project, mr).await? {
                    let own = store.load_run(run).await.is_ok_and(|r| {
                        r.step(attestmr_core::StepKind::Code)
                            .and_then(|s| s.output.as_ref())
                            .is_some_and(|o| o["review_only"] != true)
                    });
                    if own {
                        return Ok(());
                    }
                }
                if head_ref.starts_with("attestmr/") {
                    return Ok(());
                }
                self.review(
                    forge,
                    project,
                    mr,
                    Some(Fallback {
                        head_sha,
                        base_ref,
                        title,
                        description,
                    }),
                    None,
                )
                .await
            }
            ForgeEvent::Closed {
                forge,
                project,
                mr,
                merged,
            } => {
                if let Some(run) = store.run_for_mr(&forge, &project, mr).await? {
                    store
                        .append_event(
                            run,
                            None,
                            CLOSED_EVENT,
                            &serde_json::json!({ "merged": merged }),
                        )
                        .await?;
                    // Undecided findings become IGNORED now; record that while it is fresh.
                    let ctx = self.ctx.clone();
                    self.follow_up("recording verdicts", run, async move {
                        let mut out = Vec::new();
                        commands::learn_sync(&ctx, Some(&run.to_string()), &mut out).await
                    })
                    .await?;
                    // A merge is an approval too; publishing runs at most once per run.
                    if merged {
                        self.follow_up(
                            "publishing acceptance tests",
                            run,
                            publish(self.ctx.clone(), run),
                        )
                        .await?;
                    }
                }
                Ok(())
            }
            ForgeEvent::Approved {
                forge,
                project,
                mr,
                by,
            } => {
                if let Some(run) = store.run_for_mr(&forge, &project, mr).await? {
                    tracing::info!(%run, %by, "merge request approved");
                    // Kept for the run's attestation and audit evidence.
                    store
                        .append_event(
                            run,
                            None,
                            attestmr_forge::attest::APPROVED_EVENT,
                            &serde_json::json!({ "by": by }),
                        )
                        .await?;
                    self.follow_up(
                        "publishing acceptance tests",
                        run,
                        publish(self.ctx.clone(), run),
                    )
                    .await?;
                }
                Ok(())
            }
        }
    }
}

#[async_trait]
impl CommandSink for Handler {
    async fn handle(&self, event: ForgeEvent) -> Result<(), String> {
        self.apply(event).await.map_err(|e| e.to_string())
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
        let r = attestmr_forge::step::local_report(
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

/// Infers verdicts for every run on a timer, so reactions, resolved threads
/// and later commits are picked up without waiting for a webhook.
fn spawn_learn_sync(ctx: Arc<Context>, minutes: u64) {
    if minutes == 0 {
        return;
    }
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(std::time::Duration::from_secs(minutes * 60));
        // The first tick is immediate; skip it so start-up stays fast.
        tick.tick().await;
        loop {
            tick.tick().await;
            let mut out = Vec::new();
            match commands::learn_sync(&ctx, None, &mut out).await {
                Ok(()) => {
                    tracing::info!(result = %String::from_utf8_lossy(&out).trim(), "periodic verdict sync")
                }
                Err(e) => tracing::warn!(error = %e, "periodic verdict sync failed"),
            }
        }
    });
}

pub async fn serve(ctx: Context, listen: &str, learn_every_minutes: u64) -> Result<()> {
    let ctx = Arc::new(ctx);
    spawn_learn_sync(ctx.clone(), learn_every_minutes);
    let forge = ctx.config.forge.clone();
    let hook_secret = secret(
        forge.as_ref().and_then(|f| f.webhook_secret_env.as_deref()),
        &ctx,
    );
    let kind = forge.as_ref().map(|f| f.kind);
    let api_token = std::env::var("ATTESTMR_API_TOKEN")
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
    let state = attestmr_server::ServerState {
        store: ctx.store.clone(),
        data_dir: ctx.data_dir.clone(),
        github_secret: hook_secret
            .clone()
            .filter(|_| kind == Some(attestmr_core::config::ForgeKind::Github)),
        gitlab_secret: hook_secret
            .filter(|_| kind == Some(attestmr_core::config::ForgeKind::Gitlab)),
        bot_username: forge.as_ref().and_then(|f| f.bot_username.clone()),
        api_token,
        // The server has no checkout of the repository, so it never starts runs.
        sink: Arc::new(Handler {
            ctx: ctx.clone(),
            mode: Mode::Background,
            starter: None,
        }),
        reports: Some(Arc::new(CliReports { ctx: ctx.clone() })),
        metrics: attestmr_server::Metrics::default(),
    };
    let listener = tokio::net::TcpListener::bind(listen)
        .await
        .with_context(|| format!("binding {listen}"))?;
    tracing::info!(%listen, "serving webhooks");
    axum::serve(listener, attestmr_server::router(Arc::new(state))).await?;
    Ok(())
}

/// The event that started this CI job, from the CI environment.
pub fn ci_event(env: &dyn Fn(&str) -> Option<String>) -> Result<Option<ForgeEvent>> {
    if env("GITHUB_ACTIONS").as_deref() == Some("true") {
        let name = env("GITHUB_EVENT_NAME").unwrap_or_default();
        // The same payload; the workflow runs from the base branch with its
        // secrets, and review mode fetches the change through the API.
        let name = if name == "pull_request_target" {
            "pull_request".to_owned()
        } else {
            name
        };
        let path = env("GITHUB_EVENT_PATH").context("GITHUB_EVENT_PATH is not set")?;
        let payload: serde_json::Value = serde_json::from_str(
            &std::fs::read_to_string(&path).with_context(|| format!("reading {path}"))?,
        )?;
        return Ok(attestmr_server::events::github(&name, &payload));
    }
    if env("GITLAB_CI").as_deref() == Some("true") {
        let project = env("CI_PROJECT_PATH").context("CI_PROJECT_PATH is not set")?;
        // Trigger pipelines are not merge request pipelines, so the trigger passes the iid.
        let Some(mr) = env("CI_MERGE_REQUEST_IID")
            .or_else(|| env("ATTESTMR_MR_IID"))
            .and_then(|v| v.parse().ok())
        else {
            return Ok(None);
        };
        // Comments reach CI through a pipeline trigger that passes these variables.
        if let (Some(body), Some(author)) =
            (env("ATTESTMR_COMMENT"), env("ATTESTMR_COMMENT_AUTHOR"))
        {
            return Ok(Some(ForgeEvent::Comment {
                forge: "gitlab".into(),
                project,
                mr,
                author,
                body,
            }));
        }
        let labels = env("CI_MERGE_REQUEST_LABELS").unwrap_or_default();
        let labeled = labels
            .split(',')
            .any(|l| l.trim() == attestmr_server::events::RUN_LABEL);
        if !labeled && env("CI_PIPELINE_SOURCE").as_deref() == Some("merge_request_event") {
            return Ok(Some(ForgeEvent::Updated {
                forge: "gitlab".into(),
                project,
                mr,
                head_ref: env("CI_MERGE_REQUEST_SOURCE_BRANCH_NAME").unwrap_or_default(),
                base_ref: env("CI_MERGE_REQUEST_TARGET_BRANCH_NAME").unwrap_or_default(),
                title: env("CI_MERGE_REQUEST_TITLE").unwrap_or_default(),
                description: env("CI_MERGE_REQUEST_DESCRIPTION").unwrap_or_default(),
                draft: env("CI_MERGE_REQUEST_DRAFT").as_deref() == Some("true"),
                head_sha: env("CI_COMMIT_SHA").unwrap_or_default(),
            }));
        }
        if labels
            .split(',')
            .any(|l| l.trim() == attestmr_server::events::RUN_LABEL)
        {
            return Ok(Some(ForgeEvent::Labeled {
                forge: "gitlab".into(),
                project,
                mr,
                head_ref: env("CI_MERGE_REQUEST_SOURCE_BRANCH_NAME").unwrap_or_default(),
                base_ref: env("CI_MERGE_REQUEST_TARGET_BRANCH_NAME").unwrap_or_default(),
            }));
        }
        return Ok(None);
    }
    bail!("not running in GitHub Actions or GitLab CI")
}

pub async fn run_ci_event(ctx: Context, starter: Starter) -> Result<()> {
    let Some(event) = ci_event(&|k| std::env::var(k).ok())? else {
        tracing::info!("nothing for AttestMR in this CI event");
        return Ok(());
    };
    if let (ForgeEvent::Comment { author, .. }, Some(bot)) = (
        &event,
        ctx.config
            .forge
            .as_ref()
            .and_then(|f| f.bot_username.as_ref()),
    ) {
        if author.eq_ignore_ascii_case(bot) {
            return Ok(());
        }
    }
    Handler {
        ctx: Arc::new(ctx),
        mode: Mode::Inline,
        starter: Some(starter),
    }
    .apply(event)
    .await
}

#[cfg(test)]
mod tests {
    #[test]
    fn only_the_merge_requests_own_author_may_ask_without_being_an_approver() {
        assert!(super::is_author("alice", "Alice"));
        assert!(!super::is_author("mallory", "alice"));
        assert!(!super::is_author("alice", ""));
    }

    use super::*;
    use std::collections::HashMap;

    #[test]
    fn a_gitlab_merge_request_pipeline_is_an_update() {
        let vars: HashMap<&str, &str> = [
            ("GITLAB_CI", "true"),
            ("CI_PROJECT_PATH", "acme/shop"),
            ("CI_MERGE_REQUEST_IID", "8"),
            ("CI_PIPELINE_SOURCE", "merge_request_event"),
            ("CI_MERGE_REQUEST_TITLE", "Order totals"),
            ("CI_MERGE_REQUEST_DESCRIPTION", "Totals per order."),
            ("CI_MERGE_REQUEST_SOURCE_BRANCH_NAME", "feature/totals"),
            ("CI_MERGE_REQUEST_TARGET_BRANCH_NAME", "main"),
        ]
        .into();
        let env = |k: &str| vars.get(k).map(|v| v.to_string());
        assert_eq!(
            ci_event(&env).unwrap(),
            Some(ForgeEvent::Updated {
                forge: "gitlab".into(),
                project: "acme/shop".into(),
                mr: 8,
                head_ref: "feature/totals".into(),
                base_ref: "main".into(),
                title: "Order totals".into(),
                description: "Totals per order.".into(),
                draft: false,
                head_sha: String::new(),
            })
        );
    }

    #[test]
    fn gitlab_ci_variables_become_events() {
        let vars: HashMap<&str, &str> = [
            ("GITLAB_CI", "true"),
            ("CI_PROJECT_PATH", "acme/shop"),
            ("CI_MERGE_REQUEST_IID", "4"),
            ("CI_MERGE_REQUEST_LABELS", "backend,attestmr"),
            ("CI_MERGE_REQUEST_SOURCE_BRANCH_NAME", "docs"),
            ("CI_MERGE_REQUEST_TARGET_BRANCH_NAME", "main"),
        ]
        .into();
        let env = |k: &str| vars.get(k).map(|v| v.to_string());
        assert_eq!(
            ci_event(&env).unwrap(),
            Some(ForgeEvent::Labeled {
                forge: "gitlab".into(),
                project: "acme/shop".into(),
                mr: 4,
                head_ref: "docs".into(),
                base_ref: "main".into()
            })
        );
        let mut with_comment = vars.clone();
        with_comment.insert("ATTESTMR_COMMENT", "/attestmr approve");
        with_comment.insert("ATTESTMR_COMMENT_AUTHOR", "alice");
        let env = |k: &str| with_comment.get(k).map(|v| v.to_string());
        assert!(
            matches!(ci_event(&env).unwrap(), Some(ForgeEvent::Comment { author, .. }) if author == "alice")
        );
        let none = |_: &str| None;
        assert!(ci_event(&none).is_err());
    }
}
