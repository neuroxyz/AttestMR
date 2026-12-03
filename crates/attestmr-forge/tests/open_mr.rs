//! The open_mr step against the fake forge: draft first, ready only when
//! nothing blocks, and a resume updates the same merge request.
#![allow(clippy::unwrap_used, clippy::expect_used)] // Panicking is how a test fails.

mod common;

use std::collections::BTreeMap;
use std::process::Command;
use std::sync::Arc;

use async_trait::async_trait;
use attestmr_core::config::{BudgetConfig, Config};
use attestmr_core::{
    CostLedger, NewRun, Pipeline, Redactor, Role, RunStatus, StepContext, StepError, StepHandler,
    StepKind, StepOutcome, StepRegistry, Store,
};
use attestmr_forge::step::{OpenMrServices, OpenMrStep};
use attestmr_forge::StatusState;
use attestmr_llm::{LlmProvider, Providers};
use attestmr_spec::SpecDir;
use attestmr_testkit::{FakeForge, FakeLlm, ForgeCall};
use serde_json::json;

fn git(dir: &std::path::Path, args: &[&str]) {
    assert!(Command::new("git")
        .current_dir(dir)
        .args([
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@e",
            "-c",
            "core.hooksPath=/dev/null"
        ])
        .args(args)
        .status()
        .unwrap()
        .success());
}

struct Fixed(serde_json::Value);
#[async_trait]
impl StepHandler for Fixed {
    async fn run(&self, _: &StepContext) -> Result<StepOutcome, StepError> {
        Ok(StepOutcome::Completed(self.0.clone()))
    }
}

#[tokio::test]
async fn draft_while_blocked_then_ready_after_the_fix() {
    let repo = tempfile::tempdir().unwrap();
    git(repo.path(), &["init", "-q", "-b", "main"]);
    std::fs::write(
        repo.path().join("export.py"),
        "def export():\n    return []\n",
    )
    .unwrap();
    git(repo.path(), &["add", "-A"]);
    git(repo.path(), &["commit", "-qm", "init"]);

    let data = tempfile::tempdir().unwrap();
    let redactor = Redactor::new();
    redactor.register("sk-live-SECRET-123");
    let store = Store::open_in(data.path(), redactor.clone()).await.unwrap();
    let run = store
        .create_run(NewRun {
            repo: repo.path().display().to_string(),
            base_ref: "main".into(),
            plan: vec![
                StepKind::Code,
                StepKind::Risk,
                StepKind::Review,
                StepKind::OpenMr,
            ],
        })
        .await
        .unwrap();
    let branch = format!("attestmr/{}-export", run.id);
    git(repo.path(), &["checkout", "-qb", &branch]);
    std::fs::write(
        repo.path().join("export.py"),
        "def export():\n    return ['a,b']\n",
    )
    .unwrap();
    git(repo.path(), &["commit", "-qam", "export"]);
    git(repo.path(), &["checkout", "-q", "main"]);

    let dir = SpecDir::new(data.path(), &run.id.to_string());
    dir.write(&common::spec(&run.id.to_string())).unwrap();
    attestmr_spec::approve(&dir, "a", &[], true).unwrap();

    let summary = Arc::new(FakeLlm::new("summary-model"));
    for _ in 0..2 {
        summary.on_role(Role::Summary, r#"{"changes": [{"text_en": "Orders export as CSV.", "text_bn": null, "requirements": ["REQ-001"]}], "not_requested": []}"#);
    }
    let providers = Providers::from_parts(
        [(Role::Summary, summary.clone() as Arc<dyn LlmProvider>)].into(),
        BTreeMap::new(),
    );
    let forge = Arc::new(FakeForge::new());
    // The checkout has no CODEOWNERS; the forge does. The high route asks for owners.
    forge.add_file(".github/CODEOWNERS", "*.py @carol\ndocs/ @docs-team\n");
    let services = Arc::new(OpenMrServices {
        config: Config::default(),
        data_dir: data.path().to_path_buf(),
        forge: forge.clone(),
        providers,
        redactor,
    });

    let mut proven = common::proven_finding();
    proven["members"][0]["finding"]["claim"] = json!("Leaks sk-live-SECRET-123 in logs");
    let mut reg = StepRegistry::new();
    reg.register(
        StepKind::Code,
        Arc::new(Fixed(
            json!({"branch": branch, "hidden_tests": "passing", "not_delivered": []}),
        )),
    );
    reg.register(
        StepKind::Risk,
        Arc::new(Fixed(
            json!({"score": 75, "route": "high", "factors": [], "required_approvers": ["@alice"]}),
        )),
    );
    reg.register(
        StepKind::Review,
        Arc::new(Fixed(
            json!({"findings": [proven, common::agreed_finding()], "blocking": true}),
        )),
    );
    reg.register(StepKind::OpenMr, Arc::new(OpenMrStep(services.clone())));
    let done = Pipeline::new(store.clone(), reg, BudgetConfig::default())
        .drive(run.id)
        .await
        .unwrap();
    assert_eq!(done.status, RunStatus::Completed, "{:?}", done.steps);
    let out = done.step(StepKind::OpenMr).unwrap().output.clone().unwrap();
    assert_eq!(out["ready"], false);

    let calls = forge.calls();
    assert!(matches!(&calls[0], ForgeCall::Push { branch: b } if *b == branch));
    let ForgeCall::OpenDraft(mr) = &calls[1] else {
        panic!("{calls:?}")
    };
    assert_eq!(mr.title, "feat(REQ-001, REQ-002): Export orders as CSV");
    assert!(mr.body.contains("BLOCKED") && mr.body.contains("Orders export as CSV."));
    assert!(
        !mr.body.contains("sk-live-SECRET-123"),
        "secrets are redacted from the report"
    );
    assert_eq!(
        calls
            .iter()
            .filter(|c| matches!(c, ForgeCall::Inline { .. }))
            .count(),
        2
    );
    assert!(calls.iter().all(
        |c| !matches!(c, ForgeCall::Inline { body, .. } if body.contains("sk-live-SECRET-123"))
    ));
    assert!(calls.contains(&ForgeCall::Labels {
        mr: 1,
        labels: vec!["attestmr".into(), "risk:high".into()]
    }));
    assert!(calls.iter().any(|c| matches!(
        c,
        ForgeCall::Status {
            state: StatusState::Failure,
            ..
        }
    )));
    assert!(
        calls.contains(&ForgeCall::Reviewers {
            mr: 1,
            users: vec!["@alice".into(), "@carol".into()]
        }),
        "code owners of the changed file come from the forge's CODEOWNERS: {calls:?}"
    );
    assert!(
        !calls
            .iter()
            .any(|c| matches!(c, ForgeCall::MarkReady { .. })),
        "blocked merge requests stay draft"
    );

    // The fix landed and the review is clean: run the step again, as a resume would.
    let mut run = store.load_run(run.id).await.unwrap();
    for step in &mut run.steps {
        if step.kind == StepKind::Review {
            step.output = Some(json!({"findings": [common::agreed_finding()], "blocking": false}));
        }
    }
    let ctx = StepContext {
        ledger: CostLedger::load(store.clone(), run.id, BudgetConfig::default())
            .await
            .unwrap(),
        run,
        step: StepKind::OpenMr,
        attempt: 2,
        store: store.clone(),
    };
    let StepOutcome::Completed(out) = OpenMrStep(services).run(&ctx).await.unwrap() else {
        panic!()
    };
    assert_eq!(out["ready"], true, "{out}");
    let second: Vec<ForgeCall> = forge.calls().into_iter().skip(calls.len()).collect();
    assert!(
        !second.iter().any(|c| matches!(c, ForgeCall::OpenDraft(_))),
        "the same merge request is reused"
    );
    assert!(second.iter().any(|c| matches!(c, ForgeCall::UpdateDescription { body, .. } if body.contains("READY FOR HUMAN REVIEW"))));
    assert!(
        !second.iter().any(|c| matches!(c, ForgeCall::Inline { .. })),
        "inline comments are posted once"
    );
    assert!(!second
        .iter()
        .any(|c| matches!(c, ForgeCall::Reviewers { .. })));
    assert!(second.iter().any(|c| matches!(
        c,
        ForgeCall::Status {
            state: StatusState::Success,
            ..
        }
    )));
    assert_eq!(
        second
            .iter()
            .filter(|c| matches!(c, ForgeCall::MarkReady { .. }))
            .count(),
        1
    );
}

#[tokio::test]
async fn shadow_mode_blocks_nothing_and_posts_no_comments() {
    let repo = tempfile::tempdir().unwrap();
    git(repo.path(), &["init", "-q", "-b", "main"]);
    std::fs::write(
        repo.path().join("export.py"),
        "def export():\n    return []\n",
    )
    .unwrap();
    git(repo.path(), &["add", "-A"]);
    git(repo.path(), &["commit", "-qm", "init"]);
    let data = tempfile::tempdir().unwrap();
    let store = Store::open_in(data.path(), Redactor::new()).await.unwrap();
    let run = store
        .create_run(NewRun {
            repo: repo.path().display().to_string(),
            base_ref: "main".into(),
            plan: vec![StepKind::Code, StepKind::Review, StepKind::OpenMr],
        })
        .await
        .unwrap();
    let branch = format!("attestmr/{}-export", run.id);
    git(repo.path(), &["checkout", "-qb", &branch]);
    std::fs::write(
        repo.path().join("export.py"),
        "def export():\n    return ['a,b']\n",
    )
    .unwrap();
    git(repo.path(), &["commit", "-qam", "export"]);
    git(repo.path(), &["checkout", "-q", "main"]);
    let dir = SpecDir::new(data.path(), &run.id.to_string());
    dir.write(&common::spec(&run.id.to_string())).unwrap();
    attestmr_spec::approve(&dir, "a", &[], true).unwrap();

    let summary = Arc::new(FakeLlm::new("summary-model"));
    summary.on_role(Role::Summary, r#"{"changes": [{"text_en": "Orders export as CSV.", "text_bn": null, "requirements": ["REQ-001"]}], "not_requested": []}"#);
    let forge = Arc::new(FakeForge::new());
    let mut config = Config::default();
    config.policy.shadow = true;
    let services = Arc::new(OpenMrServices {
        config,
        data_dir: data.path().to_path_buf(),
        forge: forge.clone(),
        providers: Providers::from_parts(
            [(Role::Summary, summary as Arc<dyn LlmProvider>)].into(),
            BTreeMap::new(),
        ),
        redactor: Redactor::new(),
    });
    let mut reg = StepRegistry::new();
    reg.register(
        StepKind::Code,
        Arc::new(Fixed(
            json!({"branch": branch, "hidden_tests": "passing", "not_delivered": []}),
        )),
    );
    reg.register(
        StepKind::Review,
        Arc::new(Fixed(
            json!({"findings": [common::proven_finding()], "blocking": true}),
        )),
    );
    reg.register(StepKind::OpenMr, Arc::new(OpenMrStep(services)));
    let done = Pipeline::new(store, reg, BudgetConfig::default())
        .drive(run.id)
        .await
        .unwrap();
    assert_eq!(done.status, RunStatus::Completed, "{:?}", done.steps);

    let calls = forge.calls();
    let ForgeCall::OpenDraft(mr) = &calls[1] else {
        panic!("{calls:?}")
    };
    assert!(
        mr.body.starts_with("> **Shadow mode.**") && mr.body.contains("would have blocked"),
        "{}",
        mr.body
    );
    assert!(
        mr.body.contains("BLOCKED"),
        "the full report is still there"
    );
    assert!(
        !calls
            .iter()
            .any(|c| matches!(c, ForgeCall::Inline { .. } | ForgeCall::Comment { .. })),
        "{calls:?}"
    );
    assert!(!calls
        .iter()
        .any(|c| matches!(c, ForgeCall::MarkReady { .. })));
    assert!(calls.iter().any(|c| matches!(c, ForgeCall::Status { state: StatusState::Success, description, .. } if description.starts_with("shadow: would block"))), "{calls:?}");
}

/// Review mode: someone else's merge request gets a report comment, inline
/// findings and a status, and nothing else: no push, no new merge request,
/// no edited description, no ready flag, no labels or reviewers.
#[tokio::test]
async fn review_mode_comments_on_someone_elses_merge_request_and_changes_nothing() {
    let repo = tempfile::tempdir().unwrap();
    git(repo.path(), &["init", "-q", "-b", "main"]);
    std::fs::write(
        repo.path().join("export.py"),
        "def export():\n    return []\n",
    )
    .unwrap();
    git(repo.path(), &["add", "-A"]);
    git(repo.path(), &["commit", "-qm", "init"]);
    git(repo.path(), &["checkout", "-qb", "contributor/export"]);
    std::fs::write(
        repo.path().join("export.py"),
        "def export():\n    return ['a,b']\n",
    )
    .unwrap();
    git(repo.path(), &["commit", "-qam", "export"]);
    git(repo.path(), &["checkout", "-q", "main"]);

    let data = tempfile::tempdir().unwrap();
    let store = Store::open_in(data.path(), Redactor::new()).await.unwrap();
    let run = store
        .create_run(NewRun {
            repo: repo.path().display().to_string(),
            base_ref: "main".into(),
            plan: vec![StepKind::Code, StepKind::Review, StepKind::OpenMr],
        })
        .await
        .unwrap();
    let dir = SpecDir::new(data.path(), &run.id.to_string());
    dir.write(&common::spec(&run.id.to_string())).unwrap();
    attestmr_spec::approve(&dir, "review mode", &[], true).unwrap();

    let forge = Arc::new(FakeForge::new());
    let services = Arc::new(OpenMrServices {
        config: Config::default(),
        data_dir: data.path().to_path_buf(),
        forge: forge.clone(),
        providers: Providers::from_parts(BTreeMap::new(), BTreeMap::new()),
        redactor: Redactor::new(),
    });
    let mut reg = StepRegistry::new();
    reg.register(
        StepKind::Code,
        Arc::new(Fixed(json!({"branch": "contributor/export", "review_only": true, "mr": 42, "not_delivered": []}))),
    );
    reg.register(
        StepKind::Review,
        Arc::new(Fixed(
            json!({"findings": [common::proven_finding()], "blocking": true}),
        )),
    );
    reg.register(StepKind::OpenMr, Arc::new(OpenMrStep(services)));
    let done = Pipeline::new(store.clone(), reg, BudgetConfig::default())
        .drive(run.id)
        .await
        .unwrap();
    assert_eq!(done.status, RunStatus::Completed, "{:?}", done.steps);

    let calls = forge.calls();
    let Some(ForgeCall::Comment { mr: 42, body }) = calls.first() else {
        panic!("{calls:?}")
    };
    assert!(
        body.contains("Review mode") && body.contains("BLOCKED"),
        "{body}"
    );
    assert!(calls
        .iter()
        .any(|c| matches!(c, ForgeCall::Inline { mr: 42, .. })));
    assert!(calls.iter().any(|c| matches!(
        c,
        ForgeCall::Status {
            state: StatusState::Failure,
            ..
        }
    )));
    assert!(
        calls.iter().all(|c| matches!(
            c,
            ForgeCall::Comment { .. } | ForgeCall::Inline { .. } | ForgeCall::Status { .. }
        )),
        "nothing else is touched: {calls:?}"
    );
    // The run is linked, so `/attestmr dismiss` on that merge request finds it.
    assert_eq!(
        store.run_for_mr("fake", "", 42).await.unwrap(),
        Some(run.id)
    );

    // A push, and a second review that no longer finds the defect: the same
    // report comment is edited, the fix is listed and nothing is reposted.
    forge.add_comment("someone", "<!-- attestmr:report --> quoted by a person");
    let mine = forge.add_comment("attestmr-bot", body);
    let config = Config::from_toml(
        "[forge]\nkind = \"github\"\nproject = \"\"\nbot_username = \"attestmr-bot\"\n",
    )
    .unwrap();
    let services = Arc::new(OpenMrServices {
        config,
        data_dir: data.path().to_path_buf(),
        forge: forge.clone(),
        providers: Providers::from_parts(BTreeMap::new(), BTreeMap::new()),
        redactor: Redactor::new(),
    });
    let second = store
        .create_run(NewRun {
            repo: repo.path().display().to_string(),
            base_ref: "main".into(),
            plan: vec![StepKind::Code, StepKind::Review, StepKind::OpenMr],
        })
        .await
        .unwrap();
    let dir = SpecDir::new(data.path(), &second.id.to_string());
    dir.write(&common::spec(&second.id.to_string())).unwrap();
    attestmr_spec::approve(&dir, "review mode", &[], true).unwrap();
    let mut reg = StepRegistry::new();
    reg.register(
        StepKind::Code,
        Arc::new(Fixed(json!({"branch": "contributor/export", "review_only": true, "mr": 42, "not_delivered": []}))),
    );
    reg.register(
        StepKind::Review,
        Arc::new(Fixed(json!({"findings": [], "blocking": false}))),
    );
    reg.register(StepKind::OpenMr, Arc::new(OpenMrStep(services)));
    let before = forge.calls().len();
    Pipeline::new(store.clone(), reg, BudgetConfig::default())
        .drive(second.id)
        .await
        .unwrap();
    let calls: Vec<ForgeCall> = forge.calls().into_iter().skip(before).collect();
    let Some(ForgeCall::UpdateComment { mr: 42, id, body }) = calls.first() else {
        panic!("{calls:?}")
    };
    assert_eq!(*id, mine, "the bot's own comment, not the person's quote");
    assert!(
        body.contains("Resolved since the last review") && body.contains("NO PROVEN DEFECTS"),
        "{body}"
    );
    assert!(!calls
        .iter()
        .any(|c| matches!(c, ForgeCall::Comment { .. } | ForgeCall::Inline { .. })));
}

/// A CI job with an empty store still knows what earlier reviews posted:
/// the review comment carries it.
#[tokio::test]
async fn review_memory_survives_an_empty_store() {
    let repo = tempfile::tempdir().unwrap();
    git(repo.path(), &["init", "-q", "-b", "main"]);
    std::fs::write(
        repo.path().join("export.py"),
        "def export():\n    return []\n",
    )
    .unwrap();
    git(repo.path(), &["add", "-A"]);
    git(repo.path(), &["commit", "-qm", "init"]);
    git(repo.path(), &["checkout", "-qb", "contributor/export"]);
    std::fs::write(
        repo.path().join("export.py"),
        "def export():\n    return ['a,b']\n",
    )
    .unwrap();
    git(repo.path(), &["commit", "-qam", "export"]);
    git(repo.path(), &["checkout", "-q", "main"]);
    let forge = Arc::new(FakeForge::new());

    let review_once = |findings: serde_json::Value| {
        let forge = forge.clone();
        let repo = repo.path().to_path_buf();
        async move {
            // A new data directory each time, as in a CI job without a cache.
            let data = tempfile::tempdir().unwrap();
            let store = Store::open_in(data.path(), Redactor::new()).await.unwrap();
            let run = store
                .create_run(NewRun {
                    repo: repo.display().to_string(),
                    base_ref: "main".into(),
                    plan: vec![StepKind::Code, StepKind::Review, StepKind::OpenMr],
                })
                .await
                .unwrap();
            let dir = SpecDir::new(data.path(), &run.id.to_string());
            dir.write(&common::spec(&run.id.to_string())).unwrap();
            attestmr_spec::approve(&dir, "review mode", &[], true).unwrap();
            let services = Arc::new(OpenMrServices {
                config: Config::default(),
                data_dir: data.path().to_path_buf(),
                forge: forge.clone(),
                providers: Providers::from_parts(BTreeMap::new(), BTreeMap::new()),
                redactor: Redactor::new(),
            });
            let mut reg = StepRegistry::new();
            reg.register(
                StepKind::Code,
                Arc::new(Fixed(json!({"branch": "contributor/export", "review_only": true, "mr": 8, "not_delivered": []}))),
            );
            reg.register(StepKind::Review, Arc::new(Fixed(findings)));
            reg.register(StepKind::OpenMr, Arc::new(OpenMrStep(services)));
            let before = forge.calls().len();
            Pipeline::new(store, reg, BudgetConfig::default())
                .drive(run.id)
                .await
                .unwrap();
            forge
                .calls()
                .into_iter()
                .skip(before)
                .collect::<Vec<ForgeCall>>()
        }
    };
    let first =
        review_once(json!({"findings": [common::proven_finding()], "blocking": true})).await;
    let Some(ForgeCall::Comment { body, .. }) = first.first() else {
        panic!("{first:?}")
    };
    assert!(first.iter().any(|c| matches!(c, ForgeCall::Inline { .. })));
    // The forge now shows that comment, as it would to the next job.
    forge.add_comment("attestmr-bot", body);

    let second =
        review_once(json!({"findings": [common::proven_finding()], "blocking": true})).await;
    assert!(
        matches!(second.first(), Some(ForgeCall::UpdateComment { .. })),
        "{second:?}"
    );
    assert!(
        !second.iter().any(|c| matches!(c, ForgeCall::Inline { .. })),
        "the same finding is not posted twice: {second:?}"
    );
}

/// The early comment edits the existing review comment in place and keeps
/// its record of findings earlier reviews posted.
#[tokio::test]
async fn the_early_comment_updates_the_review_comment_and_keeps_what_was_posted() {
    let data = tempfile::tempdir().unwrap();
    let redactor = Redactor::new();
    redactor.register("sk-live-SECRET-123");
    let forge = Arc::new(FakeForge::new());
    forge.add_comment("someone", "Looks fine to me");
    let earlier = "<!-- attestmr:report -->\n## Report\n<!-- attestmr:posted W1siYS5weSIsIkxlYWtzIGtleXMiXV0= -->";
    let id = forge.add_comment("attestmr-bot", earlier);
    let services = OpenMrServices {
        config: Config::default(),
        data_dir: data.path().to_path_buf(),
        forge: forge.clone(),
        providers: Providers::from_parts(BTreeMap::new(), BTreeMap::new()),
        redactor,
    };
    attestmr_forge::step::post_progress(
        &services,
        42,
        "<!-- attestmr:report -->\n## ⏳ REVIEW IN PROGRESS\nkey sk-live-SECRET-123\n",
    )
    .await
    .unwrap();
    let calls = forge.calls();
    let Some(ForgeCall::UpdateComment {
        mr: 42,
        id: updated,
        body,
    }) = calls.last()
    else {
        panic!("{calls:?}");
    };
    assert_eq!(*updated, id);
    assert!(body.contains("REVIEW IN PROGRESS"));
    assert!(!body.contains("sk-live-SECRET-123"));
    assert!(body.contains("W1siYS5weSIsIkxlYWtzIGtleXMiXV0="), "{body}");
}
