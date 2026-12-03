//! The `open_mr` pipeline step: push the work branch, open a draft merge
//! request with the report, post inline comments for proven and agreed
//! findings, set the commit status, request the required approvers, and mark
//! the merge request ready only when nothing blocks. It never merges.
//!
//! Every forge action is recorded as an event, and a re-run reads those
//! events first, so resuming after a crash updates the same merge request
//! instead of opening another and never posts an inline comment twice.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use async_trait::async_trait;
use attestmr_core::store::kinds;
use attestmr_core::{
    Config, Redactor, Role, StepContext, StepError, StepHandler, StepKind, StepOutcome, UsageRecord,
};
use attestmr_llm::{MeteredProvider, Providers};
use attestmr_review::summary::{summarize, BehaviourSummary, Delivery};
use attestmr_spec::SpecDir;

use crate::report::{render, ReportInput};
use crate::{Forge, MrRef, NewMr, StatusState};

pub const MR_EVENT: &str = "forge.mr";
pub const INLINE_EVENT: &str = "forge.inline";
pub const REVIEWERS_EVENT: &str = "forge.reviewers";
pub const READY_EVENT: &str = "forge.ready";
const STATUS_CONTEXT: &str = "attestmr";

pub struct OpenMrServices {
    pub config: Config,
    pub data_dir: PathBuf,
    pub forge: Arc<dyn Forge>,
    pub providers: Providers,
    pub redactor: Redactor,
}

pub struct OpenMrStep(pub Arc<OpenMrServices>);

fn failed(e: impl std::fmt::Display) -> StepError {
    StepError::Failed(e.to_string())
}

/// Title from the spec: requirement ids plus the first requirement's title.
pub fn mr_title(spec: &attestmr_spec::Spec) -> String {
    let ids: Vec<&str> = spec
        .requirements
        .iter()
        .map(|r| r.id.as_str())
        .take(4)
        .collect();
    let first = spec
        .requirements
        .first()
        .map(|r| r.title_en.as_str())
        .unwrap_or("change");
    let mut t = format!("feat({}): {}", ids.join(", "), first);
    if spec.requirements.len() > 4 {
        t = format!("feat({}, ...): {}", ids.join(", "), first);
    }
    if t.chars().count() > 72 {
        t = t.chars().take(69).collect::<String>() + "...";
    }
    t
}

async fn head_sha(repo: &Path, branch: &str) -> Result<String, StepError> {
    let out = tokio::process::Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(["rev-parse", "--verify", &format!("refs/heads/{branch}")])
        .output()
        .await
        .map_err(failed)?;
    if !out.status.success() {
        return Err(failed(format!("branch {branch} not found")));
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_owned())
}

impl OpenMrStep {
    async fn behaviour_summary(
        &self,
        ctx: &StepContext,
        spec: &attestmr_spec::Spec,
        diff: &str,
        delivery: &Delivery,
    ) -> (Option<BehaviourSummary>, Option<String>) {
        let s = &self.0;
        let Ok(provider) = s.providers.for_role(Role::Summary) else {
            return (
                None,
                Some("no provider has the summary role; behaviour summary skipped".into()),
            );
        };
        let metered = MeteredProvider::new(
            provider.as_ref(),
            s.providers.pricing(provider.model()),
            ctx.ledger.clone(),
            StepKind::OpenMr,
        );
        let bilingual = spec.bilingual
            || matches!(
                s.config.project.team_language,
                attestmr_core::config::TeamLanguage::Bn
            );
        match summarize(&metered, spec, diff, bilingual, delivery).await {
            Ok(summary) => (Some(summary), None),
            // The report is still useful without the summary; say so instead of failing the run.
            Err(e) => (None, Some(format!("behaviour summary failed: {e}"))),
        }
    }
}

#[async_trait]
impl StepHandler for OpenMrStep {
    async fn run(&self, ctx: &StepContext) -> Result<StepOutcome, StepError> {
        let s = &self.0;
        let repo = PathBuf::from(&ctx.run.repo);
        let mut steps = BTreeMap::new();
        for step in &ctx.run.steps {
            if let Some(out) = &step.output {
                steps.insert(step.kind, out.clone());
            }
        }
        let branch = steps
            .get(&StepKind::Code)
            .and_then(|c| c["branch"].as_str())
            .map(String::from)
            .ok_or_else(|| failed("the code step recorded no work branch"))?;
        let code_out = steps.get(&StepKind::Code).cloned().unwrap_or_default();
        let (spec, _) = SpecDir::new(&s.data_dir, &ctx.run.id.to_string())
            .read_frozen()
            .map_err(failed)?;

        let review = steps.get(&StepKind::Review).cloned().unwrap_or_default();
        let failing = match review["hidden_after_fix"]["failing"].as_array() {
            Some(_) => serde_json::from_value(review["hidden_after_fix"]["failing"].clone())
                .unwrap_or_default(),
            None => steps
                .get(&StepKind::Code)
                .and_then(|c| serde_json::from_value(c["not_delivered"].clone()).ok())
                .unwrap_or_default(),
        };
        let unverified = steps
            .get(&StepKind::HiddenTests)
            .and_then(|h| serde_json::from_value(h["unverified"].clone()).ok())
            .unwrap_or_default();
        let delivery = Delivery {
            failing,
            unverified,
        };
        let diff =
            attestmr_analysis::diff::raw_diff(&repo, &ctx.run.base_ref, &branch).map_err(failed)?;
        let (summary, summary_note) = self.behaviour_summary(ctx, &spec, &diff, &delivery).await;

        let usage: Vec<UsageRecord> = ctx
            .store
            .events_of_kind(ctx.run.id, kinds::LLM_USAGE)
            .await?
            .into_iter()
            .filter_map(|e| serde_json::from_value(e.payload).ok())
            .collect();
        let events_url = s
            .config
            .forge
            .as_ref()
            .and_then(|f| f.run_url.as_ref())
            .map(|u| u.replace("{run}", &ctx.run.id.to_string()));
        let policy = learned_policy(ctx, &s.config).await?;
        let report = render(&ReportInput {
            run_id: ctx.run.id.to_string(),
            spec: &spec,
            steps,
            summary: summary.as_ref(),
            usage,
            events_url,
            dismissals: dismissals(&ctx.store, ctx.run.id).await?,
            replays: replays(&ctx.store, ctx.run.id).await?,
            policy: Some(policy.clone()),
            air_gapped: s.config.privacy.air_gapped,
            rules: rule_outcomes(&ctx.store, &ctx.run, &s.config).await?,
        });
        let shadow = s.config.policy.shadow;
        // Scanner messages and proofs can quote secrets from the code under review.
        let mut body = s.redactor.redact_str(&report.markdown);
        if shadow {
            body = format!(
                "> **Shadow mode.** AttestMR is being tried out on this repository: nothing here blocks the merge request, and findings are not posted as comments. {}\n\n{body}",
                if report.ready() { "It would have passed." } else { "It would have blocked it." }
            );
        }

        if code_out["review_only"].as_bool() == Some(true) {
            return self
                .post_review(
                    ctx,
                    &report,
                    &body,
                    &branch,
                    code_out["mr"].as_u64(),
                    shadow,
                )
                .await;
        }

        let forge = s.forge.as_ref();
        let events = ctx.store.events(ctx.run.id).await?;
        let previous: Option<MrRef> = events
            .iter()
            .rev()
            .find(|e| e.kind == MR_EVENT)
            .and_then(|e| serde_json::from_value(e.payload["mr"].clone()).ok());
        let posted: BTreeSet<String> = events
            .iter()
            .filter(|e| e.kind == INLINE_EVENT)
            .filter_map(|e| e.payload["id"].as_str().map(String::from))
            .collect();
        let reviewers_requested = events.iter().any(|e| e.kind == REVIEWERS_EVENT);
        let already_ready = events.iter().any(|e| e.kind == READY_EVENT);

        // Pushed every time: a fix loop may have added commits since the last push.
        forge.push_branch(&repo, &branch).await.map_err(failed)?;
        let title = mr_title(&spec);
        let mr = match previous {
            Some(mr) => {
                forge.update_description(&mr, &body).await.map_err(failed)?;
                mr
            }
            None => {
                let mr = forge
                    .open_draft(&NewMr {
                        head: branch.clone(),
                        base: ctx.run.base_ref.clone(),
                        title: title.clone(),
                        body: body.clone(),
                    })
                    .await
                    .map_err(failed)?;
                ctx.store
                    .append_event(
                        ctx.run.id,
                        Some(StepKind::OpenMr),
                        MR_EVENT,
                        &serde_json::json!({ "mr": mr }),
                    )
                    .await?;
                let project = s
                    .config
                    .forge
                    .as_ref()
                    .map(|f| f.project.as_str())
                    .unwrap_or("");
                ctx.store
                    .link_mr(forge.name(), project, mr.number, ctx.run.id)
                    .await?;
                mr
            }
        };

        let mut inline_posted = 0;
        // Shadow mode keeps findings in the report and on the team page only.
        for item in report
            .inline
            .iter()
            .filter(|i| !shadow && !posted.contains(&i.id))
        {
            let body = s.redactor.redact_str(&item.body);
            // A line outside the diff is rejected by the forge; fall back to a general comment.
            let id = match forge
                .inline_comment(&mr, &item.path, item.line, &body)
                .await
            {
                Ok(id) => id,
                Err(_) => forge
                    .comment(
                        &mr,
                        &format!(
                            "{}\n\n{body}",
                            crate::report::code(&format!("{}:{}", item.path, item.line))
                        ),
                    )
                    .await
                    .map_err(failed)?,
            };
            ctx.store
                .append_event(
                    ctx.run.id,
                    Some(StepKind::OpenMr),
                    INLINE_EVENT,
                    &serde_json::json!({ "id": item.id, "comment_id": id }),
                )
                .await?;
            inline_posted += 1;
        }

        let risk = ctx
            .run
            .step(StepKind::Risk)
            .and_then(|st| st.output.clone())
            .unwrap_or_default();
        let mut labels = vec!["attestmr".to_owned()];
        if let Some(route) = risk["route"].as_str() {
            labels.push(format!("risk:{route}"));
        }
        forge.add_labels(&mr, &labels).await.map_err(failed)?;

        let sha = head_sha(&repo, &branch).await?;
        let (state, description) = match (report.ready(), shadow) {
            (true, false) => (StatusState::Success, "ready for human review".to_owned()),
            (false, false) => (
                StatusState::Failure,
                format!("blocked: {}", report.blocking.join("; ")),
            ),
            (true, true) => (StatusState::Success, "shadow: would pass".to_owned()),
            (false, true) => (
                StatusState::Success,
                format!("shadow: would block: {}", report.blocking.join("; ")),
            ),
        };
        forge
            .set_status(&sha, state, STATUS_CONTEXT, &description, Some(&mr.url))
            .await
            .map_err(failed)?;

        if !reviewers_requested {
            let mut approvers: Vec<String> =
                serde_json::from_value(risk["required_approvers"].clone()).unwrap_or_default();
            let owners_known = risk["owners"].as_array().is_some_and(|o| !o.is_empty());
            let route_wants_owners = s.config.policy.routing.iter().any(|r| {
                Some(r.name.as_str()) == risk["route"].as_str()
                    && r.approvers.iter().any(|a| a == "codeowners")
            });
            if route_wants_owners && !owners_known {
                approvers.extend(forge_code_owners(forge, &repo, &ctx.run.base_ref, &branch).await);
                approvers.sort();
                approvers.dedup();
            }
            if !approvers.is_empty() {
                forge
                    .request_reviewers(&mr, &approvers)
                    .await
                    .map_err(failed)?;
                ctx.store
                    .append_event(
                        ctx.run.id,
                        Some(StepKind::OpenMr),
                        REVIEWERS_EVENT,
                        &serde_json::json!({ "users": approvers }),
                    )
                    .await?;
            }
        }

        if report.ready() && !already_ready && !shadow {
            forge
                .mark_ready(&mr, &format!("Draft: {title}"))
                .await
                .map_err(failed)?;
            ctx.store
                .append_event(
                    ctx.run.id,
                    Some(StepKind::OpenMr),
                    READY_EVENT,
                    &serde_json::json!({ "mr": mr.number }),
                )
                .await?;
        }

        Ok(StepOutcome::Completed(serde_json::json!({
            "forge": forge.name(),
            "mr": mr,
            "ready": report.ready(),
            "blocking": report.blocking,
            "inline_posted": inline_posted,
            "summary": summary,
            "summary_note": summary_note,
        })))
    }
}

impl OpenMrStep {
    /// Review mode: the merge request belongs to someone else. The report
    /// becomes a comment, findings become inline comments and the commit
    /// gets a status; nothing is pushed, and the description, draft state,
    /// labels and reviewers are left as their author set them.
    async fn post_review(
        &self,
        ctx: &StepContext,
        report: &crate::report::Report,
        body: &str,
        branch: &str,
        mr: Option<u64>,
        shadow: bool,
    ) -> Result<StepOutcome, StepError> {
        let s = &self.0;
        let Some(number) = mr else {
            return Ok(StepOutcome::Completed(serde_json::json!({
                "posted": false,
                "ready": report.ready(),
                "blocking": report.blocking,
            })));
        };
        let forge = s.forge.as_ref();
        let mr = MrRef {
            number,
            url: String::new(),
            node_id: None,
        };
        let project = s
            .config
            .forge
            .as_ref()
            .map(|f| f.project.as_str())
            .unwrap_or("");
        // Findings already posted on this merge request by an earlier
        // review (an earlier push), by file and claim: line numbers move.
        let key = |path: &str, claim: &str| format!("{path}\u{1f}{claim}");
        let earlier_run = ctx
            .store
            .run_for_mr(forge.name(), project, number)
            .await?
            .filter(|r| *r != ctx.run.id);
        let mut earlier: BTreeMap<String, (String, String)> = BTreeMap::new();
        if let Some(prev) = earlier_run {
            for e in ctx.store.events_of_kind(prev, INLINE_EVENT).await? {
                if let (Some(path), Some(claim)) =
                    (e.payload["path"].as_str(), e.payload["claim"].as_str())
                {
                    earlier.insert(key(path, claim), (path.to_owned(), claim.to_owned()));
                }
            }
        }
        // `/attestmr dismiss` on this merge request then finds this run.
        ctx.store
            .link_mr(forge.name(), project, number, ctx.run.id)
            .await?;
        let events = ctx.store.events(ctx.run.id).await?;
        let posted: BTreeSet<String> = events
            .iter()
            .filter(|e| e.kind == INLINE_EVENT)
            .filter_map(|e| e.payload["id"].as_str().map(String::from))
            .collect();
        // One review comment per merge request, updated on every push: found
        // by its marker, and only if AttestMR's account wrote it.
        let existing = own_report_comment(s, &mr).await;
        // The comment carries what earlier reviews posted, so a CI job that
        // starts with an empty store still knows.
        if let Some(c) = &existing {
            for (path, claim) in read_posted(&c.body) {
                earlier.insert(key(&path, &claim), (path, claim));
            }
        }
        let current: BTreeSet<String> = report
            .inline
            .iter()
            .map(|i| key(&i.path, &i.claim))
            .collect();
        let resolved: Vec<&(String, String)> = earlier
            .iter()
            .filter(|(k, _)| !current.contains(*k))
            .map(|(_, v)| v)
            .collect();
        let mut text = body.to_owned();
        if !resolved.is_empty() {
            text.push_str(
                "\n### Resolved since the last review\n\nNo longer found on this push:\n\n",
            );
            for (path, claim) in &resolved {
                text.push_str(&format!(
                    "- {}: {}\n",
                    crate::report::code(path),
                    crate::report::esc(claim)
                ));
            }
        }
        let posted_now: Vec<(String, String)> = report
            .inline
            .iter()
            .map(|i| (i.path.clone(), i.claim.clone()))
            .collect();
        text.push_str(&write_posted(&posted_now));
        let updated = match &existing {
            Some(c) => forge.update_comment(&mr, c.id, &text).await.is_ok(),
            None => false,
        };
        if !updated {
            forge.comment(&mr, &text).await.map_err(failed)?;
        }
        let mut inline_posted = 0;
        for item in report.inline.iter().filter(|i| {
            !shadow && !posted.contains(&i.id) && !earlier.contains_key(&key(&i.path, &i.claim))
        }) {
            let text = s.redactor.redact_str(&item.body);
            let id = match forge
                .inline_comment(&mr, &item.path, item.line, &text)
                .await
            {
                Ok(id) => id,
                Err(_) => forge
                    .comment(
                        &mr,
                        &format!(
                            "{}\n\n{text}",
                            crate::report::code(&format!("{}:{}", item.path, item.line))
                        ),
                    )
                    .await
                    .map_err(failed)?,
            };
            ctx.store
                .append_event(
                    ctx.run.id,
                    Some(StepKind::OpenMr),
                    INLINE_EVENT,
                    &serde_json::json!({ "id": item.id, "comment_id": id, "path": item.path, "claim": item.claim }),
                )
                .await?;
            inline_posted += 1;
        }
        // Findings carried over from the earlier review stay known to the
        // next one, though they were not posted again.
        for item in report
            .inline
            .iter()
            .filter(|i| earlier.contains_key(&key(&i.path, &i.claim)))
        {
            ctx.store
                .append_event(
                    ctx.run.id,
                    Some(StepKind::OpenMr),
                    INLINE_EVENT,
                    &serde_json::json!({ "id": item.id, "comment_id": null, "path": item.path, "claim": item.claim, "carried": true }),
                )
                .await?;
        }
        let repo = PathBuf::from(&ctx.run.repo);
        let sha = head_sha(&repo, branch).await?;
        let (state, description) = match (report.ready(), shadow) {
            (true, _) => (StatusState::Success, "no proven defects".to_owned()),
            (false, true) => (
                StatusState::Success,
                format!("shadow: would block: {}", report.blocking.join("; ")),
            ),
            (false, false) => (
                StatusState::Failure,
                format!("blocked: {}", report.blocking.join("; ")),
            ),
        };
        forge
            .set_status(&sha, state, STATUS_CONTEXT, &description, None)
            .await
            .map_err(failed)?;
        Ok(StepOutcome::Completed(serde_json::json!({
            "forge": forge.name(),
            "mr": mr,
            "posted": true,
            "ready": report.ready(),
            "blocking": report.blocking,
            "inline_posted": inline_posted,
            "report_comment": if updated { "updated" } else { "posted" },
            "resolved": resolved.len(),
        })))
    }
}

const POSTED: &str = "<!-- attestmr:posted ";

/// The findings a review comment stands for, hidden in it: base64 JSON, so
/// no claim text can end the HTML comment early.
/// The review comment AttestMR wrote on a merge request, if any: found by
/// its marker and, with `bot_username` set, only if that account wrote it.
async fn own_report_comment(s: &OpenMrServices, mr: &MrRef) -> Option<crate::ForgeComment> {
    let bot = s.config.forge.as_ref().and_then(|f| f.bot_username.clone());
    s.forge.comments(mr).await.ok().and_then(|all| {
        all.into_iter()
            .filter(|c| {
                c.body.contains(crate::report::MARKER)
                    && bot
                        .as_deref()
                        .is_none_or(|b| c.author.eq_ignore_ascii_case(b))
            })
            .max_by_key(|c| c.id)
    })
}

/// Puts `body` (which starts with the report marker) in the review comment
/// while the full review runs, keeping the record of findings earlier
/// reviews posted so the final report still knows them.
pub async fn post_progress(
    s: &OpenMrServices,
    number: u64,
    body: &str,
) -> Result<(), crate::ForgeError> {
    let mr = MrRef {
        number,
        url: String::new(),
        node_id: None,
    };
    let existing = own_report_comment(s, &mr).await;
    let mut text = s.redactor.redact_str(body);
    if let Some(c) = &existing {
        text.push_str(&write_posted(&read_posted(&c.body)));
    }
    match &existing {
        Some(c) if s.forge.update_comment(&mr, c.id, &text).await.is_ok() => {}
        _ => {
            s.forge.comment(&mr, &text).await?;
        }
    }
    Ok(())
}

fn write_posted(items: &[(String, String)]) -> String {
    use base64::Engine;
    let json = serde_json::to_vec(items).unwrap_or_default();
    format!(
        "\n{POSTED}{} -->\n",
        base64::engine::general_purpose::STANDARD.encode(json)
    )
}

fn read_posted(body: &str) -> Vec<(String, String)> {
    use base64::Engine;
    body.find(POSTED)
        .map(|i| &body[i + POSTED.len()..])
        .and_then(|rest| rest.split(" -->").next())
        .and_then(|b64| {
            base64::engine::general_purpose::STANDARD
                .decode(b64.trim())
                .ok()
        })
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

/// Stands in for `open_mr` when no forge is configured, so a local run
/// finishes instead of failing after all the paid work; `attestmr report`
/// prints the same report.
pub struct NoForgeStep;

#[async_trait]
impl StepHandler for NoForgeStep {
    async fn run(&self, _ctx: &StepContext) -> Result<StepOutcome, StepError> {
        Ok(StepOutcome::Skipped {
            reason: "no [forge] configured; print the report with `attestmr report <run>`".into(),
        })
    }
}

/// The report for a run as it stands, with the behaviour summary from the
/// last `open_mr` output when there is one. Makes no model or forge calls.
pub async fn local_report(
    store: &attestmr_core::Store,
    data_dir: &Path,
    run: &attestmr_core::Run,
    config: &Config,
) -> Result<crate::report::Report, StepError> {
    let mut steps = BTreeMap::new();
    for step in &run.steps {
        if let Some(out) = &step.output {
            steps.insert(step.kind, out.clone());
        }
    }
    let summary: Option<BehaviourSummary> = steps
        .get(&StepKind::OpenMr)
        .and_then(|o| serde_json::from_value(o["summary"].clone()).ok());
    let (spec, _) = SpecDir::new(data_dir, &run.id.to_string())
        .read_frozen()
        .map_err(failed)?;
    let usage: Vec<UsageRecord> = store
        .events_of_kind(run.id, kinds::LLM_USAGE)
        .await?
        .into_iter()
        .filter_map(|e| serde_json::from_value(e.payload).ok())
        .collect();
    let events_url = config
        .forge
        .as_ref()
        .and_then(|f| f.run_url.as_ref())
        .map(|u| u.replace("{run}", &run.id.to_string()));
    Ok(render(&ReportInput {
        run_id: run.id.to_string(),
        spec: &spec,
        steps,
        summary: summary.as_ref(),
        usage,
        events_url,
        dismissals: dismissals(store, run.id).await?,
        replays: replays(store, run.id).await?,
        air_gapped: config.privacy.air_gapped,
        rules: rule_outcomes(store, run, config).await?,
        policy: attestmr_learn::current_policy(store, &run.repo, &config.policy.learn)
            .await
            .ok(),
    }))
}

async fn dismissals(
    store: &attestmr_core::Store,
    run: attestmr_core::RunId,
) -> Result<Vec<attestmr_security::gate::HumanDismissal>, StepError> {
    Ok(store
        .events_of_kind(run, attestmr_security::gate::DISMISS_EVENT)
        .await?
        .into_iter()
        .filter_map(|e| serde_json::from_value(e.payload).ok())
        .collect())
}

pub const REFRESH_EVENT: &str = "forge.refreshed";

/// Re-renders and republishes the report of a finished run, e.g. after a
/// human dismissal. Runs only the `open_mr` handler: no scanners, reviewers
/// or agents, and the run's state machine is left as it is.
pub async fn refresh_mr(
    services: Arc<OpenMrServices>,
    store: &attestmr_core::Store,
    run: attestmr_core::RunId,
) -> Result<serde_json::Value, StepError> {
    let loaded = store.load_run(run).await?;
    store
        .append_event(
            run,
            Some(StepKind::OpenMr),
            REFRESH_EVENT,
            &serde_json::json!({}),
        )
        .await?;
    let ctx = StepContext {
        ledger: attestmr_core::CostLedger::load(
            store.clone(),
            run,
            services.config.policy.budgets.clone(),
        )
        .await?,
        run: loaded,
        step: StepKind::OpenMr,
        attempt: 1,
        store: store.clone(),
    };
    match OpenMrStep(services).run(&ctx).await? {
        StepOutcome::Completed(v) => Ok(v),
        other => Ok(serde_json::json!({ "outcome": format!("{other:?}") })),
    }
}

/// The repository's learned policy, logged on the run whenever it differs
/// from what this run last used, so every change is auditable.
async fn learned_policy(
    ctx: &StepContext,
    config: &Config,
) -> Result<attestmr_learn::policy::LearnedPolicy, StepError> {
    let policy = attestmr_learn::current_policy(&ctx.store, &ctx.run.repo, &config.policy.learn)
        .await
        .map_err(|e| StepError::Failed(e.to_string()))?;
    let last = ctx
        .store
        .events_of_kind(ctx.run.id, attestmr_learn::policy::POLICY_EVENT)
        .await?
        .pop()
        .map(|e| e.payload);
    let now = serde_json::to_value(&policy).unwrap_or_default();
    if last.as_ref() != Some(&now) && (!policy.is_empty() || last.is_some()) {
        ctx.store
            .append_event(
                ctx.run.id,
                Some(StepKind::OpenMr),
                attestmr_learn::policy::POLICY_EVENT,
                &now,
            )
            .await?;
    }
    Ok(policy)
}

/// Owners of the changed files from the CODEOWNERS file on the forge, for
/// checkouts that lack one (shallow CI clones, sparse checkouts). Errors only
/// mean fewer reviewers are requested, so they are not fatal.
pub async fn forge_code_owners(
    forge: &dyn Forge,
    repo: &Path,
    base: &str,
    branch: &str,
) -> Vec<String> {
    let mut rules = Vec::new();
    for path in attestmr_analysis::risk::CODEOWNERS_PATHS {
        if let Ok(Some(text)) = forge.read_file(path, base).await {
            rules = attestmr_analysis::risk::parse_codeowners(&text);
            break;
        }
    }
    if rules.is_empty() {
        return Vec::new();
    }
    let Ok(changed) = attestmr_analysis::diff::changed_lines(repo, base, branch) else {
        return Vec::new();
    };
    let mut owners: Vec<String> = changed
        .files
        .keys()
        .chain(changed.deleted.iter())
        .flat_map(|f| attestmr_analysis::risk::owners_for(&rules, f))
        .collect();
    owners.sort();
    owners.dedup();
    owners
}

pub const ACCEPTANCE_EVENT: &str = "forge.acceptance_suite";
/// Directory the published acceptance suite is written to.
pub const ACCEPTANCE_DIR: &str = "acceptance";

fn git_in(dir: &Path, args: &[&str]) -> Result<String, StepError> {
    let out = std::process::Command::new("git")
        .arg("-C")
        .arg(dir)
        .args([
            "-c",
            "core.hooksPath=/dev/null",
            "-c",
            "commit.gpgsign=false",
        ])
        .args(args)
        .output()
        .map_err(failed)?;
    if !out.status.success() {
        return Err(failed(format!(
            "git {}: {}",
            args.join(" "),
            String::from_utf8_lossy(&out.stderr).trim()
        )));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// After a person approves the merge request, proposes the hidden tests as a
/// permanent acceptance suite in a follow-up draft merge request. Runs once
/// per run; later calls return the merge request already opened. Off unless
/// `[policy.hidden_tests] publish_after_approval` is set.
pub async fn publish_acceptance_suite(
    services: &OpenMrServices,
    store: &attestmr_core::Store,
    run: attestmr_core::RunId,
) -> Result<Option<MrRef>, StepError> {
    let s = services;
    if !s.config.policy.hidden_tests.publish_after_approval {
        return Ok(None);
    }
    let events = store.events(run).await?;
    if let Some(e) = events.iter().rev().find(|e| e.kind == ACCEPTANCE_EVENT) {
        return Ok(serde_json::from_value(e.payload["mr"].clone()).ok());
    }
    let loaded = store.load_run(run).await?;
    let branch = loaded
        .step(StepKind::Code)
        .and_then(|st| {
            st.output
                .as_ref()
                .and_then(|o| o["branch"].as_str().map(String::from))
        })
        .ok_or_else(|| failed("the run has no work branch"))?;
    let key = std::env::var(&s.config.policy.hidden_tests.seal_key_env).ok();
    let Some(suite) =
        attestmr_spec::hidden::read_suite(&s.data_dir, &run.to_string(), key.as_deref())
            .map_err(failed)?
    else {
        return Ok(None);
    };
    if suite.tests.is_empty() {
        return Ok(None);
    }
    let repo = PathBuf::from(&loaded.repo);
    let new_branch = format!("{branch}-acceptance");
    let tmp = tempfile::tempdir().map_err(failed)?;
    let wt = tmp.path().join("wt");
    let wt_s = wt.display().to_string();
    git_in(
        &repo,
        &["worktree", "add", "-q", "-B", &new_branch, &wt_s, &branch],
    )?;
    let result = async {
        let tests: Vec<&attestmr_spec::hidden::HiddenTest> = suite.tests.iter().collect();
        let mut reqs: Vec<&str> = suite.tests.iter().map(|t| t.requirement.as_str()).collect();
        reqs.sort();
        reqs.dedup();
        let run_cmd = if suite.language == attestmr_spec::hidden::TestLanguage::Native {
            // Tests in the project's own framework go where they were written
            // to run, so the project's test command picks them up.
            let mut paths = Vec::new();
            for t in &tests {
                let Some(path) = t.path.as_deref().filter(|p| attestmr_spec::native::safe_path(p)) else {
                    continue;
                };
                let file = wt.join(path);
                if file.exists() {
                    continue;
                }
                if let Some(dir) = file.parent() {
                    std::fs::create_dir_all(dir).map_err(failed)?;
                }
                std::fs::write(&file, &t.code).map_err(failed)?;
                paths.push(path.to_owned());
            }
            let mut add = vec!["add".to_owned(), "--".to_owned()];
            add.extend(paths);
            let add: Vec<&str> = add.iter().map(String::as_str).collect();
            git_in(&wt, &add)?;
            s.config.project.test_commands.join(" && ")
        } else {
            attestmr_spec::hidden::workspace::write_suite_to(&wt, ACCEPTANCE_DIR, suite.language, &tests).map_err(failed)?;
            let run_cmd = match suite.language {
                attestmr_spec::hidden::TestLanguage::TypeScript => format!("npx vitest run --config {ACCEPTANCE_DIR}/vitest.config.mjs"),
                _ => format!("python -m pytest {ACCEPTANCE_DIR}"),
            };
            std::fs::write(
                wt.join(ACCEPTANCE_DIR).join("README.md"),
                format!(
                    "# Acceptance tests\n\nWritten from the approved spec (hash `{}`) before the code existed, and kept from the coding agent while it worked. They cover {}.\n\nRun them with `{run_cmd}`.\n",
                    suite.spec_hash,
                    reqs.join(", ")
                ),
            )
            .map_err(failed)?;
            git_in(&wt, &["add", "--", ACCEPTANCE_DIR])?;
            run_cmd
        };
        let message = format!("test({}): add acceptance tests\n", reqs.join(", "));
        git_in(&wt, &["-c", &format!("user.name={}", s.config.workers.bot_name), "-c", &format!("user.email={}", s.config.workers.bot_email), "commit", "-q", "-m", &message])?;
        Ok::<_, StepError>((reqs.iter().map(|r| (*r).to_owned()).collect::<Vec<_>>(), run_cmd))
    }
    .await;
    let _ = git_in(&repo, &["worktree", "remove", "--force", &wt_s]);
    let (reqs, run_cmd) = result?;

    let forge = s.forge.as_ref();
    forge
        .push_branch(&repo, &new_branch)
        .await
        .map_err(failed)?;
    let body = s.redactor.redact_str(&format!(
        "The hidden acceptance tests from run `{run}`, proposed as a permanent suite now that the change was approved.\n\nThey were written from the approved spec before the code existed and were never shown to the coding agent. Requirements covered: {}.\n\nRun them with `{run_cmd}`. AttestMR never merges; a person decides.\n",
        reqs.join(", ")
    ));
    let mr = forge
        .open_draft(&NewMr {
            head: new_branch,
            base: loaded.base_ref.clone(),
            title: format!("test: add acceptance tests for {}", reqs.join(", ")),
            body,
        })
        .await
        .map_err(failed)?;
    store
        .append_event(
            run,
            Some(StepKind::OpenMr),
            ACCEPTANCE_EVENT,
            &serde_json::json!({ "mr": mr }),
        )
        .await?;
    let project = s
        .config
        .forge
        .as_ref()
        .map(|f| f.project.as_str())
        .unwrap_or("");
    store.link_mr(forge.name(), project, mr.number, run).await?;
    Ok(Some(mr))
}

async fn replays(
    store: &attestmr_core::Store,
    run: attestmr_core::RunId,
) -> Result<Vec<attestmr_review::replay::Replayed>, StepError> {
    Ok(store
        .events_of_kind(run, attestmr_review::replay::REPLAY_EVENT)
        .await?
        .into_iter()
        .filter_map(|e| serde_json::from_value(e.payload).ok())
        .collect())
}

/// The team's `[[policy.rules]]` evaluated on a run.
pub async fn rules_for(
    store: &attestmr_core::Store,
    run: &attestmr_core::Run,
    config: &Config,
) -> Result<Vec<crate::policy_rules::RuleOutcome>, StepError> {
    rule_outcomes(store, run, config).await
}

async fn rule_outcomes(
    store: &attestmr_core::Store,
    run: &attestmr_core::Run,
    config: &Config,
) -> Result<Vec<crate::policy_rules::RuleOutcome>, StepError> {
    if config.policy.rules.is_empty() {
        return Ok(Vec::new());
    }
    let out = |k: StepKind| {
        run.step(k)
            .and_then(|st| st.output.clone())
            .unwrap_or(serde_json::Value::Null)
    };
    let branch = out(StepKind::Code)["branch"].as_str().map(String::from);
    let changed: Vec<String> = match &branch {
        Some(b) => attestmr_analysis::diff::changed_files(
            std::path::Path::new(&run.repo),
            &run.base_ref,
            b,
        )
        .map(|f| f.into_iter().map(|(_, p)| p).collect())
        .unwrap_or_default(),
        None => Vec::new(),
    };
    let approved_by: Vec<String> = store
        .events_of_kind(run.id, crate::attest::APPROVED_EVENT)
        .await?
        .into_iter()
        .filter_map(|e| e.payload["by"].as_str().map(String::from))
        .collect();
    Ok(crate::policy_rules::evaluate(
        &config.policy.rules,
        &crate::policy_rules::RuleInput {
            changed_files: &changed,
            security: &out(StepKind::Security),
            test: &out(StepKind::Test),
            approved_by: &approved_by,
        },
    ))
}
