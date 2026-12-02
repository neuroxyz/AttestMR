//! Incidents linked to the run that introduced the failing lines.
#![allow(clippy::unwrap_used, clippy::expect_used)] // Panicking is how a test fails.

use std::path::Path;
use std::sync::Arc;

use async_trait::async_trait;
use attestmr_core::config::BudgetConfig;
use attestmr_core::{
    NewRun, Pipeline, Redactor, StepContext, StepError, StepHandler, StepKind, StepOutcome,
    StepRegistry, Store,
};
use attestmr_learn::incidents::{link, Incident};
use serde_json::json;

struct Fixed(serde_json::Value);
#[async_trait]
impl StepHandler for Fixed {
    async fn run(&self, _: &StepContext) -> Result<StepOutcome, StepError> {
        Ok(StepOutcome::Completed(self.0.clone()))
    }
}

fn git(dir: &Path, args: &[&str]) {
    assert!(std::process::Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .status()
        .unwrap()
        .success());
}

#[tokio::test]
async fn incidents_link_to_the_run_and_say_whether_it_was_flagged() {
    let repo = tempfile::tempdir().unwrap();
    let r = repo.path();
    git(r, &["init", "-q", "-b", "main"]);
    std::fs::write(r.join("fees.py"), "def fee(days):\n    return 0\n").unwrap();
    git(r, &["add", "-A"]);
    git(
        r,
        &[
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@example.com",
            "commit",
            "-qm",
            "init",
        ],
    );
    git(r, &["checkout", "-qb", "attestmr/r1"]);
    std::fs::write(r.join("fees.py"), "def fee(days):\n    rate = days / 0\n    return rate\n\n\ndef late(days):\n    return days - 1\n").unwrap();
    git(
        r,
        &[
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@example.com",
            "commit",
            "-qam",
            "fees",
        ],
    );
    git(r, &["checkout", "-q", "main"]);
    git(
        r,
        &[
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@example.com",
            "merge",
            "-q",
            "--no-ff",
            "-m",
            "merge",
            "attestmr/r1",
        ],
    );

    let data = tempfile::tempdir().unwrap();
    let store = Store::open_in(data.path(), Redactor::new()).await.unwrap();
    let run = store
        .create_run(NewRun {
            repo: r.canonicalize().unwrap().display().to_string(),
            base_ref: "main~1".into(),
            plan: vec![StepKind::Code, StepKind::Review],
        })
        .await
        .unwrap();
    let mut reg = StepRegistry::new();
    reg.register(
        StepKind::Code,
        Arc::new(Fixed(json!({"branch": "attestmr/r1"}))),
    );
    reg.register(StepKind::Review, Arc::new(Fixed(json!({"findings": [{"members": [{"finding": {"location": {"file": "fees.py", "start_line": 2, "end_line": 2}}}]}]}))));
    Pipeline::new(store.clone(), reg, BudgetConfig::default())
        .drive(run.id)
        .await
        .unwrap();

    let at = |id: &str, line: u32| Incident {
        source: "manual".into(),
        id: id.into(),
        title: "ZeroDivisionError".into(),
        url: None,
        frames: vec![("fees.py".into(), line)],
    };
    let flagged = link(&store, r, &at("INC-1", 2)).await.unwrap();
    assert_eq!(flagged.len(), 1);
    assert!(flagged[0].flagged);
    assert_eq!(flagged[0].run, run.id.to_string());
    let missed = link(&store, r, &at("INC-2", 7)).await.unwrap();
    assert!(!missed[0].flagged, "line 7 had no finding");
    // Linking again does not record twice.
    link(&store, r, &at("INC-1", 2)).await.unwrap();
    let s = attestmr_learn::stats::collect(
        &store,
        &r.canonicalize().unwrap().display().to_string(),
        10,
    )
    .await
    .unwrap();
    assert_eq!(
        s.incidents,
        (1, 1),
        "one run with incidents, and one of them flagged"
    );
    assert_eq!(
        store
            .events_of_kind(run.id, attestmr_learn::incidents::INCIDENT_EVENT)
            .await
            .unwrap()
            .len(),
        2
    );
}
