//! The code step: agent → guardrails → commit → hidden tests → retry.
#![allow(clippy::unwrap_used, clippy::expect_used)] // Panicking is how a test fails.

mod common;

use std::sync::{Arc, Mutex};

use attestmr_core::config::{AgentKind, BudgetConfig, Config};
use attestmr_core::{NewRun, Pipeline, Redactor, RunStatus, StepKind, StepRegistry, Store};
use attestmr_sandbox::SandboxSpec;
use attestmr_spec::hidden::{keygen, seal, HiddenSuite, HiddenTest, TestLanguage};
use attestmr_spec::SpecDir;
use attestmr_testkit::FakeSandbox;
use attestmr_workers::step::{CodeServices, CodeStep};

const HIDDEN_MARKER: &str = "assert hello('Rafi') == 'hi Rafi'  # hidden-marker-5521";

fn fake(tasks: Arc<Mutex<Vec<String>>>) -> FakeSandbox {
    let sb = FakeSandbox::new();
    sb.on_fn("agent", move |spec: &SandboxSpec| {
        let task_dir = spec
            .mounts
            .iter()
            .find(|m| m.container == "/task")
            .unwrap()
            .host
            .clone();
        let task = std::fs::read_to_string(task_dir.join("TASK.md")).unwrap();
        tasks.lock().unwrap().push(task.clone());
        let fixed = task.contains("— failing");
        let body = if fixed {
            "def hello(name):\n    return 'hi ' + name\n"
        } else {
            "def hello(name):\n    return 'hello'\n"
        };
        std::fs::write(spec.workdir.join("src/app.py"), body).unwrap();
        if !fixed {
            std::fs::write(
                spec.workdir.join(".env"),
                "API_KEY=sk-live-abcdefghijklmnopqrstuvwxyz\n",
            )
            .unwrap();
        }
        FakeSandbox::ok("agent transcript line")
    });
    sb.on("import pytest", FakeSandbox::ok(""));
    sb.on_fn("pytest", |spec: &SandboxSpec| {
        let src = std::fs::read_to_string(spec.workdir.join("src/app.py")).unwrap();
        let case = if src.contains("'hi ' + name") {
            r#"<testcase classname="test_req001_c1_greets" name="test_req001_c1_greets"/>"#.to_owned()
        } else {
            r#"<testcase classname="test_req001_c1_greets" name="test_req001_c1_greets"><failure message="assert 'hello' == 'hi Rafi'">x</failure></testcase>"#.to_owned()
        };
        std::fs::write(spec.workdir.join(".pg-junit.xml"), format!("<testsuites><testsuite>{case}</testsuite></testsuites>")).unwrap();
        FakeSandbox::ok("")
    });
    sb
}

#[tokio::test]
async fn retries_with_limited_feedback_until_hidden_tests_pass() {
    let repo = common::repo();
    let data = tempfile::tempdir().unwrap();
    let (secret, _) = keygen();
    std::env::set_var("PG_CODE_TEST_KEY", &secret);

    let mut config = Config::default();
    config.policy.hidden_tests.seal_key_env = "PG_CODE_TEST_KEY".into();
    config.workers.bot_name = "AttestMR Bot".into();
    config.workers.bot_email = "bot@example.com".into();
    let mut agent = common::agent(AgentKind::Command);
    agent.command = vec!["agent".into()];
    config.workers.agents.insert("fake".into(), agent);
    config.workers.default = Some("fake".into());

    let store = Store::open_in(data.path(), Redactor::new()).await.unwrap();
    let run = store
        .create_run(NewRun {
            repo: repo.path().display().to_string(),
            base_ref: "main".into(),
            plan: vec![StepKind::Code],
        })
        .await
        .unwrap();
    let mut spec = common::spec();
    spec.run_id = run.id.to_string();
    let dir = SpecDir::new(data.path(), &run.id.to_string());
    dir.write(&spec).unwrap();
    attestmr_spec::approve(&dir, "alice", &[], true).unwrap();
    let suite = HiddenSuite {
        run_id: run.id.to_string(),
        spec_hash: spec.hash(),
        language: TestLanguage::Python,
        author_model: "author".into(),
        tests: vec![HiddenTest {
            key: "test_req001_c1_greets".into(),
            requirement: "REQ-001".into(),
            criterion: 1,
            code: format!(
                "from src.app import hello\n\ndef test_req001_c1_greets():\n    {HIDDEN_MARKER}\n"
            ),
            path: None,
        }],
        unverified: vec![],
        dropped: vec![],
        native_language: None,
    };
    seal(data.path(), &suite, &secret).unwrap();

    let tasks = Arc::new(Mutex::new(Vec::new()));
    let services = Arc::new(CodeServices {
        config,
        data_dir: data.path().to_path_buf(),
        sandbox: Arc::new(fake(tasks.clone())),
        redactor: Redactor::new(),
    });
    let mut reg = StepRegistry::new();
    reg.register(StepKind::Code, Arc::new(CodeStep(services)));
    let pipeline = Pipeline::new(store.clone(), reg, BudgetConfig::default());
    let run = pipeline.drive(run.id).await.unwrap();
    assert_eq!(run.status, RunStatus::Completed, "{:?}", run.steps);

    let out = run.step(StepKind::Code).unwrap().output.clone().unwrap();
    assert_eq!(out["attempts"], 2);
    assert_eq!(out["hidden_tests"], "passing");
    let branch = out["branch"].as_str().unwrap().to_owned();
    assert!(branch.starts_with("attestmr/") && branch.ends_with("-greet-by-name"));

    // Attempt 2 was told which criterion failed and what was rejected, nothing more.
    let tasks = tasks.lock().unwrap().clone();
    assert_eq!(tasks.len(), 2);
    let second = &tasks[1];
    assert!(
        second.contains(
            "REQ-001: Given a name, when hello is called, then it returns 'hi <name>' — failing"
        ),
        "{second}"
    );
    assert!(second.contains("Rejected change to .env"));
    for leak in [
        "hidden-marker-5521",
        "Rafi",
        "test_req001",
        "assert 'hello'",
    ] {
        assert!(!second.contains(leak), "task leaks {leak:?}");
    }

    // The branch has the fix, no .env, no transcript, and bot-authored commits.
    let files = common::git(repo.path(), &["ls-tree", "-r", "--name-only", &branch]);
    assert!(!files.contains(".env") && !files.contains("TASK.md"));
    let log = common::git(repo.path(), &["log", "-p", &format!("main..{branch}")]);
    assert!(
        log.contains("'hi ' + name")
            && !log.contains("agent transcript line")
            && !log.contains("sk-live")
    );
    assert!(
        common::git(repo.path(), &["log", "-1", "--format=%an|%s", &branch])
            .starts_with("AttestMR Bot|feat(REQ-001): greet by name")
    );
    // The worktree is gone; the branch stays.
    assert!(!data
        .path()
        .join("worktrees")
        .join(run.id.to_string())
        .exists());
    let attempts = store.events_of_kind(run.id, "code.attempt").await.unwrap();
    assert_eq!(attempts.len(), 2);
    assert!(!serde_json::to_string(&attempts)
        .unwrap()
        .contains("hidden-marker-5521"));
}
