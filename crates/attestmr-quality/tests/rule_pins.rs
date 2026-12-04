//! The business-rule check: each changed rule put back alone, in parallel
//! copies of the checkout, most important first.
#![allow(clippy::unwrap_used, clippy::expect_used)] // Panicking is how a test fails.

use std::collections::BTreeSet;
use std::process::Command;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use attestmr_core::config::{BudgetConfig, Config, Language};
use attestmr_core::{
    NewRun, Pipeline, Redactor, RunStatus, StepContext, StepError, StepHandler, StepKind,
    StepOutcome, StepRegistry, Store,
};
use attestmr_quality::mutation_step::MutationStep;
use attestmr_sandbox::SandboxSpec;
use attestmr_testkit::FakeSandbox;
use attestmr_workers::step::CodeServices;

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

const BEFORE: &str = "def charge(amount):\n    if amount < 0:\n        raise ValueError('negative')\n    return amount\n\n\ndef ship(order):\n    order.save()\n    return order\n\n\ndef fee(total):\n    return total * 0.05\n";
const AFTER: &str = "def charge(amount):\n    return amount\n\n\ndef ship(order):\n    return order\n\n\ndef fee(total):\n    return total * 0.07\n";

// Several threads, as in the server: the fake sandbox never yields.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn rules_are_checked_in_parallel_copies_and_each_gets_its_verdict() {
    let repo = tempfile::tempdir().unwrap();
    git(repo.path(), &["init", "-q", "-b", "main"]);
    std::fs::create_dir_all(repo.path().join("src")).unwrap();
    std::fs::write(repo.path().join("src/billing.py"), BEFORE).unwrap();
    git(repo.path(), &["add", "-A"]);
    git(repo.path(), &["commit", "-qm", "init"]);
    git(repo.path(), &["checkout", "-qb", "work"]);
    std::fs::write(repo.path().join("src/billing.py"), AFTER).unwrap();
    git(repo.path(), &["commit", "-qam", "change billing"]);

    let mut config = Config::default();
    config.project.languages = vec![Language::Python];
    config.project.test_commands = vec!["pytest -q".into()];
    config.policy.mutation.parallel = 3;

    // The tests notice the old guard and the old fee, not the old save().
    let dirs: Arc<Mutex<Vec<std::path::PathBuf>>> = Arc::default();
    let seen = dirs.clone();
    let sb = FakeSandbox::new();
    sb.on_fn("pytest", move |spec: &SandboxSpec| {
        let src = std::fs::read_to_string(spec.workdir.join("src/billing.py")).unwrap();
        seen.lock().unwrap().push(spec.workdir.clone());
        std::thread::sleep(std::time::Duration::from_millis(50));
        if src.contains("raise ValueError") || src.contains("0.05") {
            FakeSandbox::fail(1, "1 failed")
        } else {
            FakeSandbox::ok("3 passed")
        }
    });

    let data = tempfile::tempdir().unwrap();
    let store = Store::open_in(data.path(), Redactor::new()).await.unwrap();
    let run = store
        .create_run(NewRun {
            repo: repo.path().display().to_string(),
            base_ref: "main".into(),
            plan: vec![StepKind::Code, StepKind::Mutation],
        })
        .await
        .unwrap();
    let services = Arc::new(CodeServices {
        config,
        data_dir: data.path().to_path_buf(),
        sandbox: Arc::new(sb),
        redactor: Redactor::new(),
    });
    let mut reg = StepRegistry::new();
    reg.register(
        StepKind::Code,
        Arc::new(Fixed(serde_json::json!({"branch": "work"}))),
    );
    reg.register(StepKind::Mutation, Arc::new(MutationStep(services)));
    let pipeline = Pipeline::new(store, reg, BudgetConfig::default());
    let run = pipeline.drive(run.id).await.unwrap();
    assert_eq!(run.status, RunStatus::Completed, "{:?}", run.steps);
    let out = run
        .step(StepKind::Mutation)
        .unwrap()
        .output
        .clone()
        .unwrap();
    let changes = out["rules"]["changes"].as_array().unwrap();
    let verdict = |function: &str, kind: &str| {
        changes
            .iter()
            .find(|c| c["function"] == function && c["kind"] == kind)
            .map(|c| {
                (
                    c["pinned"].clone(),
                    c["status"].as_str().unwrap().to_owned(),
                )
            })
            .unwrap_or_else(|| panic!("no {kind} in {function}: {changes:#?}"))
    };
    assert_eq!(
        verdict("charge", "guard_removed"),
        (true.into(), "pinned".into())
    );
    assert_eq!(
        verdict("ship", "effect_removed"),
        (false.into(), "not_pinned".into())
    );
    assert_eq!(
        verdict("fee", "value_changed"),
        (true.into(), "pinned".into())
    );

    let used: BTreeSet<_> = dirs.lock().unwrap().iter().cloned().collect();
    assert!(used.len() >= 2, "one checkout for every rule: {used:?}");
    assert!(
        used.iter().all(|d| !d.exists()),
        "parallel copies are removed afterwards"
    );
}
