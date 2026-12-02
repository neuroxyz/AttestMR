//! The mutation step with a fake cosmic-ray, against visible and hidden tests.
#![allow(clippy::unwrap_used, clippy::expect_used)] // Panicking is how a test fails.

use std::process::Command;
use std::sync::Arc;

use async_trait::async_trait;
use attestmr_core::config::{BudgetConfig, Config, Language};
use attestmr_core::{
    NewRun, Pipeline, Redactor, RunStatus, StepContext, StepError, StepHandler, StepKind,
    StepOutcome, StepRegistry, StepStatus, Store,
};
use attestmr_quality::mutation_step::MutationStep;
use attestmr_sandbox::SandboxSpec;
use attestmr_spec::hidden::{keygen, seal, HiddenSuite, HiddenTest, TestLanguage};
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

const REPORT_VISIBLE: &str = "[job-id] a\nsrc/calc.py core/NumberReplacer 0\nworker outcome: normal, test outcome: killed\n@@ -4,1 +4,1 @@\n-    return a + b\n+    return a - b\n\
[job-id] b\nsrc/calc.py core/ReplaceComparisonOperator_Gt_GtE 0\nworker outcome: normal, test outcome: survived\n@@ -5,1 +5,1 @@\n-    return x > 0\n+    return x >= 0\n";

async fn setup(
    enabled: bool,
) -> (
    tempfile::TempDir,
    tempfile::TempDir,
    Pipeline,
    attestmr_core::RunId,
) {
    let repo = tempfile::tempdir().unwrap();
    git(repo.path(), &["init", "-q", "-b", "main"]);
    std::fs::create_dir_all(repo.path().join("src")).unwrap();
    std::fs::write(
        repo.path().join("src/calc.py"),
        "def one():\n    return 1\n",
    )
    .unwrap();
    git(repo.path(), &["add", "-A"]);
    git(repo.path(), &["commit", "-qm", "init"]);
    git(repo.path(), &["checkout", "-qb", "work"]);
    std::fs::write(
        repo.path().join("src/calc.py"),
        "def one():\n    return 1\ndef add(a, b):\n    return a + b\n    return x > 0\n",
    )
    .unwrap();
    git(repo.path(), &["commit", "-qam", "feat"]);

    let data = tempfile::tempdir().unwrap();
    let (secret, _) = keygen();
    let key_env = if enabled {
        "PG_MUT_KEY_ON"
    } else {
        "PG_MUT_KEY_OFF"
    };
    std::env::set_var(key_env, &secret);
    let mut config = Config::default();
    config.project.languages = vec![Language::Python];
    config.policy.mutation.enabled = enabled;
    config.policy.hidden_tests.seal_key_env = key_env.into();

    let sb = FakeSandbox::new();
    sb.on_fn("cosmic-ray init", |spec: &SandboxSpec| {
        let hidden = spec.workdir.join(".attestmr_hidden").exists();
        let report = if hidden {
            REPORT_VISIBLE.replace("survived", "killed")
        } else {
            REPORT_VISIBLE.to_owned()
        };
        std::fs::write(spec.workdir.join(".pg-cr-report.txt"), report).unwrap();
        assert!(
            std::fs::read_to_string(spec.workdir.join(".pg-cosmic.toml"))
                .unwrap()
                .contains("src/calc.py")
        );
        FakeSandbox::ok("")
    });

    let store = Store::open_in(data.path(), Redactor::new()).await.unwrap();
    let run = store
        .create_run(NewRun {
            repo: repo.path().display().to_string(),
            base_ref: "main".into(),
            plan: vec![StepKind::Code, StepKind::Mutation],
        })
        .await
        .unwrap();
    let suite = HiddenSuite {
        run_id: run.id.to_string(),
        spec_hash: "h".into(),
        language: TestLanguage::Python,
        author_model: "m".into(),
        tests: vec![HiddenTest {
            key: "test_req001_c1_x".into(),
            requirement: "REQ-001".into(),
            criterion: 1,
            code: "def test_req001_c1_x():\n    pass\n".into(),
            path: None,
        }],
        unverified: vec![],
        dropped: vec![],
        native_language: None,
    };
    seal(data.path(), &suite, &secret).unwrap();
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
    (
        repo,
        data,
        Pipeline::new(store, reg, BudgetConfig::default()),
        run.id,
    )
}

#[tokio::test]
async fn scores_visible_and_hidden_tests_separately() {
    let (_r, _d, pipeline, id) = setup(true).await;
    let run = pipeline.drive(id).await.unwrap();
    assert_eq!(run.status, RunStatus::Completed, "{:?}", run.steps);
    let out = run
        .step(StepKind::Mutation)
        .unwrap()
        .output
        .clone()
        .unwrap();
    assert_eq!(out["visible"]["score"], 0.5);
    assert_eq!(out["visible"]["surviving"][0]["line"], 5);
    assert_eq!(out["visible"]["surviving"][0]["file"], "src/calc.py");
    assert_eq!(out["hidden"]["score"], 1.0);
}

#[tokio::test]
async fn skipped_unless_enabled_or_required() {
    let (_r, _d, pipeline, id) = setup(false).await;
    let run = pipeline.drive(id).await.unwrap();
    assert_eq!(
        run.step(StepKind::Mutation).unwrap().status,
        StepStatus::Skipped
    );
}
