//! The test step: visible commands, changed-line coverage, a request for tests.
#![allow(clippy::unwrap_used, clippy::expect_used)] // Panicking is how a test fails.

use std::process::Command;
use std::sync::Arc;

use async_trait::async_trait;
use attestmr_core::config::{AgentConfig, AgentKind, BudgetConfig, Config, Language};
use attestmr_core::{
    NewRun, Pipeline, Redactor, RunStatus, StepContext, StepError, StepHandler, StepKind,
    StepOutcome, StepRegistry, Store,
};
use attestmr_quality::step::TestStep;
use attestmr_sandbox::SandboxSpec;
use attestmr_spec::spec::SCHEMA_VERSION;
use attestmr_spec::{
    Criterion, InterfaceContract, Priority, Requirement, SourceLanguage, Spec, SpecDir,
};
use attestmr_testkit::FakeSandbox;
use attestmr_workers::step::CodeServices;

fn git(dir: &std::path::Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .current_dir(dir)
        .args([
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@example.com",
            "-c",
            "core.hooksPath=/dev/null",
        ])
        .args(args)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).into_owned()
}

struct FakeCode(String);
#[async_trait]
impl StepHandler for FakeCode {
    async fn run(&self, _: &StepContext) -> Result<StepOutcome, StepError> {
        Ok(StepOutcome::Completed(
            serde_json::json!({ "branch": self.0 }),
        ))
    }
}

fn spec(run: &str) -> Spec {
    Spec {
        schema_version: SCHEMA_VERSION,
        run_id: run.into(),
        bilingual: false,
        sources: vec![],
        requirements: vec![Requirement {
            id: "REQ-001".into(),
            title_en: "Double".into(),
            title_bn: None,
            statement: "double(x) returns 2x".into(),
            acceptance_criteria: vec![Criterion {
                given: "x".into(),
                when: "doubled".into(),
                then: "2x".into(),
            }],
            priority: Priority::Must,
            source_refs: vec![],
            source_language: SourceLanguage::En,
            open_questions: vec![],
        }],
        contract: InterfaceContract::default(),
        non_goals: vec![],
        contradictions: vec![],
        flags: vec![],
        quarantined: vec![],
        notes: vec![],
    }
}

#[tokio::test]
async fn low_coverage_asks_the_agent_for_tests_then_remeasures() {
    let repo = tempfile::tempdir().unwrap();
    git(repo.path(), &["init", "-q", "-b", "main"]);
    std::fs::create_dir_all(repo.path().join("src")).unwrap();
    std::fs::write(repo.path().join("src/app.py"), "def one():\n    return 1\n").unwrap();
    git(repo.path(), &["add", "-A"]);
    git(repo.path(), &["commit", "-qm", "init"]);
    git(repo.path(), &["checkout", "-qb", "work"]);
    std::fs::write(
        repo.path().join("src/app.py"),
        "def one():\n    return 1\n\ndef double(x):\n    return 2 * x\n",
    )
    .unwrap();
    git(repo.path(), &["commit", "-qam", "feat"]);
    git(repo.path(), &["checkout", "-q", "main"]);

    let sb = FakeSandbox::new();
    sb.on_fn("coverage run", |spec: &SandboxSpec| {
        // Lines 4-5 (the new function) count as covered once a test exists.
        let tested = spec.workdir.join("tests/test_app.py").exists();
        let executed = if tested { "[1, 2, 4, 5]" } else { "[1, 2, 4]" };
        let missing = if tested { "[]" } else { "[5]" };
        std::fs::write(
            spec.workdir.join(".pg-coverage.json"),
            format!(r#"{{"files": {{"src/app.py": {{"executed_lines": {executed}, "missing_lines": {missing}}}}}}}"#),
        )
        .unwrap();
        FakeSandbox::ok("")
    });
    sb.on("pytest -q", FakeSandbox::ok("1 passed"));
    sb.on_fn("agent", |spec: &SandboxSpec| {
        let task_dir = spec
            .mounts
            .iter()
            .find(|m| m.container == "/task")
            .unwrap()
            .host
            .clone();
        let task = std::fs::read_to_string(task_dir.join("TASK.md")).unwrap();
        assert!(task.contains("src/app.py: lines 5"), "{task}");
        std::fs::create_dir_all(spec.workdir.join("tests")).unwrap();
        std::fs::write(
            spec.workdir.join("tests/test_app.py"),
            "from src.app import double\n\ndef test_double():\n    assert double(2) == 4\n",
        )
        .unwrap();
        FakeSandbox::ok("")
    });

    let data = tempfile::tempdir().unwrap();
    let mut config = Config::default();
    config.project.languages = vec![Language::Python];
    config.project.test_commands = vec!["pytest -q".into()];
    config.workers.agents.insert(
        "fake".into(),
        AgentConfig {
            kind: AgentKind::Command,
            image: "i".into(),
            model: None,
            api_key_env: None,
            endpoints: vec![],
            timeout_secs: 60,
            max_turns: None,
            max_budget_usd: None,
            command: vec!["agent".into()],
            codex_sandbox: None,
            auth: Default::default(),
            opencode_config: None,
        },
    );
    config.workers.default = Some("fake".into());

    let store = Store::open_in(data.path(), Redactor::new()).await.unwrap();
    let run = store
        .create_run(NewRun {
            repo: repo.path().display().to_string(),
            base_ref: "main".into(),
            plan: vec![StepKind::Code, StepKind::Test],
        })
        .await
        .unwrap();
    let dir = SpecDir::new(data.path(), &run.id.to_string());
    dir.write(&spec(&run.id.to_string())).unwrap();
    attestmr_spec::approve(&dir, "alice", &[], true).unwrap();
    // The fake code step names the branch the real one would have created.
    let branch = format!("attestmr/{}-double", run.id);
    git(repo.path(), &["branch", &branch, "work"]);

    let services = Arc::new(CodeServices {
        config,
        data_dir: data.path().to_path_buf(),
        sandbox: Arc::new(sb),
        redactor: Redactor::new(),
    });
    let mut reg = StepRegistry::new();
    reg.register(StepKind::Code, Arc::new(FakeCode(branch.clone())));
    reg.register(StepKind::Test, Arc::new(TestStep(services)));
    let run = Pipeline::new(store, reg, BudgetConfig::default())
        .drive(run.id)
        .await
        .unwrap();
    assert_eq!(run.status, RunStatus::Completed, "{:?}", run.steps);

    let out = run.step(StepKind::Test).unwrap().output.clone().unwrap();
    assert_eq!(out["add_tests_attempts"], 1);
    assert_eq!(out["changed_line_coverage"]["ratio"], 1.0);
    assert_eq!(out["tests_passed"], true);
    assert!(
        git(repo.path(), &["ls-tree", "-r", "--name-only", &branch]).contains("tests/test_app.py")
    );
}
