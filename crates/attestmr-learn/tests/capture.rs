//! Verdicts inferred from recorded forge events and later commits.
#![allow(clippy::unwrap_used, clippy::expect_used)] // Panicking is how a test fails.

use std::process::Command;
use std::sync::Arc;

use async_trait::async_trait;
use attestmr_core::config::BudgetConfig;
use attestmr_core::{
    NewRun, Pipeline, Redactor, RunStatus, StepContext, StepError, StepHandler, StepKind,
    StepOutcome, StepRegistry, Store,
};
use attestmr_learn::capture::{
    record_accept, repo_verdicts, sync, LearnStep, Reactions, CLOSED_EVENT, VERDICT_EVENT,
};
use attestmr_learn::verdict::Verdict;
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

struct Thumbs;
#[async_trait]
impl Reactions for Thumbs {
    async fn thumbs_down(&self, mr: u64, comment_id: u64) -> Result<Vec<String>, String> {
        assert_eq!(mr, 5);
        Ok(if comment_id == 103 {
            vec!["carol".into()]
        } else {
            vec![]
        })
    }

    async fn resolutions(&self, _mr: u64) -> Result<Vec<(u64, bool)>, String> {
        // RF-1's thread is resolved; whether its code changed decides the verdict.
        Ok(vec![(101, true)])
    }
}

fn finding(
    id: &str,
    tier: &str,
    category: &str,
    reviewer: &str,
    file: &str,
    line: u32,
) -> serde_json::Value {
    json!({"id": id, "tier": tier, "category": category, "blocking": tier == "PROVEN", "regression": false, "dispute": null,
        "proof": if tier == "PROVEN" { json!({"type": "FailingTest", "language": "python", "code": "x"}) } else { json!(null) },
        "members": [{"reviewer": reviewer, "verdict": {"verdict": "not_reproduced"}, "finding": {"id": "x", "category": category,
            "location": {"file": file, "start_line": line, "end_line": line}, "claim": "c", "expected_behaviour": "e", "proof": {"type": "None"}}}]})
}

#[tokio::test]
async fn verdicts_from_commits_commands_reactions_and_merge() {
    let repo = tempfile::tempdir().unwrap();
    git(repo.path(), &["init", "-q", "-b", "main"]);
    let body: String = (1..=30).map(|i| format!("line{i}\n")).collect();
    std::fs::write(repo.path().join("app.py"), &body).unwrap();
    git(repo.path(), &["add", "-A"]);
    git(repo.path(), &["commit", "-qm", "init"]);

    let data = tempfile::tempdir().unwrap();
    let store = Store::open_in(data.path(), Redactor::new()).await.unwrap();
    let run = store
        .create_run(NewRun {
            repo: repo.path().display().to_string(),
            base_ref: "main".into(),
            plan: vec![
                StepKind::Code,
                StepKind::Risk,
                StepKind::Review,
                StepKind::Learn,
            ],
        })
        .await
        .unwrap();
    let branch = format!("attestmr/{}-x", run.id);
    git(repo.path(), &["checkout", "-qb", &branch]);

    let findings = vec![
        finding("RF-1", "PROVEN", "correctness", "A", "app.py", 10),
        finding("RF-2", "AGREED", "maintainability", "B", "app.py", 20),
        finding("RF-3", "AGREED", "performance", "A", "app.py", 25),
        finding("RF-4", "AGREED", "concurrency", "B", "app.py", 3),
    ];
    for (i, f) in findings.iter().enumerate() {
        store
            .append_event(
                run.id,
                Some(StepKind::OpenMr),
                "forge.inline",
                &json!({"id": f["id"], "comment_id": 101 + i}),
            )
            .await
            .unwrap();
    }
    store
        .append_event(
            run.id,
            Some(StepKind::OpenMr),
            "forge.mr",
            &json!({"mr": {"number": 5, "url": "u", "node_id": null}}),
        )
        .await
        .unwrap();
    for (role, model) in [("reviewer_a", "model-a"), ("reviewer_b", "model-b")] {
        store.append_event(run.id, Some(StepKind::Review), "llm.usage", &json!({"provider": "p", "model": model, "role": role, "input_tokens": 1, "output_tokens": 1, "cost": 0})).await.unwrap();
    }

    let mut reg = StepRegistry::new();
    reg.register(StepKind::Code, Arc::new(Fixed(json!({"branch": branch}))));
    reg.register(StepKind::Risk, Arc::new(Fixed(json!({"route": "medium"}))));
    reg.register(
        StepKind::Review,
        Arc::new(Fixed(json!({"findings": findings}))),
    );
    reg.register(StepKind::Learn, Arc::new(LearnStep));
    let done = Pipeline::new(store.clone(), reg, BudgetConfig::default())
        .drive(run.id)
        .await
        .unwrap();
    assert_eq!(done.status, RunStatus::Completed);
    assert_eq!(
        done.step(StepKind::Learn).unwrap().output.as_ref().unwrap()["posted"],
        4
    );

    // Before the fix: a thread resolved without a change, and a reaction.
    let early: Vec<(String, String)> = sync(&store, run.id, Some(&Thumbs))
        .await
        .unwrap()
        .iter()
        .map(|v| (v.finding.clone(), v.reason.clone()))
        .collect();
    assert_eq!(
        early,
        vec![
            (
                "RF-1".to_owned(),
                "thread resolved without a change".to_owned()
            ),
            ("RF-3".to_owned(), "thumbs-down by carol".to_owned())
        ]
    );

    // A human fixes RF-1's line; RF-2 is dismissed; RF-4 gets no attention.
    let fixed = body.replace("line10\n", "line10 fixed\n");
    std::fs::write(repo.path().join("app.py"), fixed).unwrap();
    git(repo.path(), &["commit", "-qam", "fix"]);
    attestmr_security::step::record_dismissal(
        &store,
        run.id,
        "RF-2",
        "alice",
        "we allow long functions in generated code",
    )
    .await
    .unwrap();
    store
        .append_event(run.id, None, CLOSED_EVENT, &json!({"merged": true}))
        .await
        .unwrap();

    let verdicts = sync(&store, run.id, Some(&Thumbs)).await.unwrap();
    let get = |id: &str| verdicts.iter().find(|v| v.finding == id).unwrap();
    assert_eq!(get("RF-1").verdict, Verdict::Accepted);
    assert_eq!(get("RF-1").reason, "thread resolved after a change");
    assert_eq!(
        (
            get("RF-1").posted.model.as_str(),
            get("RF-1").posted.proof_type.as_str(),
            get("RF-1").posted.risk_band.as_str()
        ),
        ("model-a", "FailingTest", "medium")
    );
    assert_eq!(get("RF-2").verdict, Verdict::Dismissed);
    assert_eq!(
        get("RF-2").dismiss_reason.as_deref(),
        Some("we allow long functions in generated code")
    );
    assert_eq!(get("RF-2").posted.reviewer, "reviewer_b");
    assert_eq!(get("RF-3").verdict, Verdict::Dismissed);
    assert_eq!(get("RF-4").verdict, Verdict::Ignored);
    assert_eq!(get("RF-4").posted.path_pattern, "*.py");

    // Syncing again changes nothing; an explicit accept overrides the reaction.
    let before = store
        .events_of_kind(run.id, VERDICT_EVENT)
        .await
        .unwrap()
        .len();
    sync(&store, run.id, Some(&Thumbs)).await.unwrap();
    assert_eq!(
        store
            .events_of_kind(run.id, VERDICT_EVENT)
            .await
            .unwrap()
            .len(),
        before
    );
    record_accept(&store, run.id, "RF-3", "carol")
        .await
        .unwrap();
    sync(&store, run.id, Some(&Thumbs)).await.unwrap();
    let all = repo_verdicts(&store, &repo.path().display().to_string())
        .await
        .unwrap();
    assert_eq!(all.len(), 4);
    assert_eq!(
        all.iter()
            .find(|(_, v)| v.finding == "RF-3")
            .unwrap()
            .1
            .verdict,
        Verdict::Accepted
    );
}
