//! Worktrees, task files and transcripts.
#![allow(clippy::unwrap_used, clippy::expect_used)] // Panicking is how a test fails.

mod common;

use std::sync::Arc;

use attestmr_core::config::{AgentKind, ProjectConfig, SandboxConfig};
use attestmr_core::Redactor;
use attestmr_sandbox::SandboxSpec;
use attestmr_testkit::FakeSandbox;
use attestmr_workers::{
    commit_message, ChangeKind, CoderWorker, Invocation, InvocationContext, Task, Worker, Worktree,
};

struct Echo;
impl CoderWorker for Echo {
    fn name(&self) -> &'static str {
        "echo"
    }
    fn invocation(&self, ctx: &InvocationContext) -> Invocation {
        Invocation {
            argv: vec!["agent".into(), ctx.prompt.into()],
            ..Invocation::default()
        }
    }
}

fn task(attempt: u32, feedback: Vec<String>) -> Task {
    Task {
        spec: common::spec(),
        project: ProjectConfig::default(),
        allowed_paths: vec!["**".into()],
        feedback,
        attempt,
    }
}

#[tokio::test]
async fn parallel_runs_get_separate_worktrees_and_branches() {
    let repo = common::repo();
    let root = tempfile::tempdir().unwrap();
    let (a, b) = tokio::join!(
        Worktree::create(repo.path(), root.path(), "run-a", "greet", "main"),
        Worktree::create(repo.path(), root.path(), "run-b", "greet", "main")
    );
    let (a, b) = (a.unwrap(), b.unwrap());
    assert_ne!(a.path, b.path);
    assert_eq!(a.branch, "attestmr/run-a-greet");
    std::fs::write(a.path.join("src/a.py"), "A = 1\n").unwrap();
    std::fs::write(b.path.join("src/b.py"), "B = 1\n").unwrap();
    a.commit("feat(REQ-001): a", "Bot", "bot@example.com")
        .await
        .unwrap()
        .unwrap();
    b.commit("feat(REQ-001): b", "Bot", "bot@example.com")
        .await
        .unwrap()
        .unwrap();

    let files_a = common::git(
        repo.path(),
        &["ls-tree", "-r", "--name-only", "attestmr/run-a-greet"],
    );
    let files_b = common::git(
        repo.path(),
        &["ls-tree", "-r", "--name-only", "attestmr/run-b-greet"],
    );
    assert!(files_a.contains("src/a.py") && !files_a.contains("src/b.py"));
    assert!(files_b.contains("src/b.py") && !files_b.contains("src/a.py"));
    assert!(common::git(
        repo.path(),
        &["log", "-1", "--format=%an <%ae>", "attestmr/run-a-greet"]
    )
    .contains("Bot <bot@example.com>"));
    // The user's checkout is untouched.
    assert!(!repo.path().join("src/a.py").exists());

    // Resuming reuses the same worktree and branch.
    let again = Worktree::create(repo.path(), root.path(), "run-a", "greet", "main")
        .await
        .unwrap();
    assert_eq!(again.path, a.path);
    a.remove().await.unwrap();
    assert!(!a.path.exists());
    assert!(
        common::git(repo.path(), &["branch", "--list", "attestmr/run-a-greet"]).contains("run-a"),
        "branch kept for the MR"
    );
}

#[tokio::test]
async fn task_lives_outside_the_repo_and_transcript_never_reaches_it() {
    let repo = common::repo();
    let root = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    let wt = Worktree::create(repo.path(), root.path(), "run-t", "greet", "main")
        .await
        .unwrap();

    let sandbox = FakeSandbox::new();
    sandbox.on_fn("agent", |spec: &SandboxSpec| {
        // Imitates an agent: reads the mounted task, edits code, prints a transcript.
        std::fs::write(
            spec.workdir.join("src/app.py"),
            "def hello(name):\n    return f'hi {name}'\n",
        )
        .unwrap();
        std::fs::write(
            spec.workdir.join("src/test_app.py"),
            "def test_hello():\n    assert True\n",
        )
        .unwrap();
        FakeSandbox::ok("TRANSCRIPT-MARKER-7731 thinking about hello()")
    });
    let worker = Worker {
        adapter: Arc::new(Echo),
        agent: common::agent(AgentKind::Command),
        sandbox: Arc::new(sandbox),
        sandbox_config: SandboxConfig::default(),
        redactor: Redactor::new(),
        transcripts_dir: data.path().join("transcripts/run-t"),
    };
    let scratch = data.path().join("runs/run-t/attempt-1");
    // A scratch directory inside the repository is refused.
    assert!(worker
        .prepare(&wt, &task(1, vec![]), &wt.path.join("tmp"))
        .is_err());
    let prepared = worker.prepare(&wt, &task(1, vec![]), &scratch).unwrap();
    let task_md = std::fs::read_to_string(scratch.join("task/TASK.md")).unwrap();
    assert!(task_md.contains("REQ-001 — Greet by name") && task_md.contains("Localisation"));

    let result = worker.run(&prepared).await.unwrap();
    let paths: Vec<(&str, ChangeKind)> = result
        .changed_files
        .iter()
        .map(|c| (c.path.as_str(), c.kind))
        .collect();
    assert_eq!(
        paths,
        vec![
            ("src/app.py", ChangeKind::Modified),
            ("src/test_app.py", ChangeKind::Added)
        ]
    );
    assert!(result.transcript_path.starts_with(data.path()));
    assert!(std::fs::read_to_string(&result.transcript_path)
        .unwrap()
        .contains("TRANSCRIPT-MARKER-7731"));

    wt.commit(
        &commit_message(&[("REQ-001".into(), "Greet by name".into())]),
        "Bot",
        "bot@example.com",
    )
    .await
    .unwrap();
    let tree = common::git(repo.path(), &["ls-tree", "-r", "--name-only", &wt.branch]);
    assert!(!tree.contains("TASK.md"), "{tree}");
    let all = common::git(repo.path(), &["log", "-p", &wt.branch]);
    assert!(
        !all.contains("TRANSCRIPT-MARKER-7731") && !all.contains("/task/TASK.md is"),
        "transcript or task leaked into the branch"
    );
    assert!(
        common::git(repo.path(), &["log", "-1", "--format=%s", &wt.branch])
            .starts_with("feat(REQ-001): greet by name")
    );

    // Feedback from an earlier attempt appears in the next task.
    let fb = task(
        2,
        vec![
            "- REQ-001: Given a name, when hello is called, then it returns 'hi <name>' — failing"
                .into(),
        ],
    )
    .render();
    assert!(fb.contains("## Feedback from attempt 1") && fb.contains("— failing"));
}

#[tokio::test]
async fn tampering_with_the_git_pointer_is_detected() {
    let repo = common::repo();
    let root = tempfile::tempdir().unwrap();
    let wt = Worktree::create(repo.path(), root.path(), "run-g", "x", "main")
        .await
        .unwrap();
    std::fs::write(wt.path.join(".git"), "gitdir: /etc\n").unwrap();
    assert!(!wt.gitfile_intact());
    assert!(matches!(
        wt.changes().await,
        Err(attestmr_workers::WorkerError::GitTampered)
    ));
    wt.reset().await.unwrap();
    assert!(wt.gitfile_intact());
}
