//! GenericCommand with a fake agent script, in a real container.
#![allow(clippy::unwrap_used, clippy::expect_used)] // Panicking is how a test fails.

mod common;

use std::sync::Arc;

use attestmr_core::config::{AgentKind, ContainerRuntime, ProjectConfig, SandboxConfig};
use attestmr_core::Redactor;
use attestmr_sandbox::runtime::detect;
use attestmr_sandbox::ContainerSandbox;
use attestmr_workers::adapters::adapter_for;
use attestmr_workers::{ChangeKind, Task, Worker, Worktree};

#[tokio::test]
async fn fake_agent_script_edits_files_in_the_worktree() {
    let rt = match detect(ContainerRuntime::Auto).await {
        Ok(rt) => rt,
        Err(e) => return eprintln!("skipping: {e}"),
    };
    let have_alpine = std::process::Command::new(&rt.binary)
        .args(["image", "inspect", "alpine:3.21"])
        .output()
        .unwrap()
        .status
        .success()
        || std::process::Command::new(&rt.binary)
            .args(["pull", "-q", "alpine:3.21"])
            .status()
            .unwrap()
            .success();
    if !have_alpine {
        return eprintln!("skipping: alpine image unavailable");
    }
    let repo = common::repo();
    let root = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    let wt = Worktree::create(repo.path(), root.path(), "run-g", "greet", "main")
        .await
        .unwrap();

    let mut agent = common::agent(AgentKind::Command);
    agent.image = "alpine:3.21".into();
    // The "agent" proves it can read the task, then implements the change.
    agent.command = vec![
        "sh".into(),
        "-c".into(),
        "grep -q 'REQ-001' {task_file} && printf 'def hello(name):\\n    return \"hi \" + name\\n' > src/app.py && touch src/new.py && echo agent-done".into(),
    ];
    let worker = Worker {
        adapter: adapter_for(AgentKind::Command).unwrap(),
        agent,
        sandbox: Arc::new(ContainerSandbox::new(rt)),
        sandbox_config: SandboxConfig::default(),
        redactor: Redactor::new(),
        transcripts_dir: data.path().join("transcripts"),
    };
    let task = Task {
        spec: common::spec(),
        project: ProjectConfig::default(),
        allowed_paths: vec!["**".into()],
        feedback: vec![],
        attempt: 1,
    };
    let prepared = worker
        .prepare(&wt, &task, &data.path().join("scratch"))
        .unwrap();
    let result = worker.run(&prepared).await.unwrap();
    assert_eq!(
        result.exit,
        Some(0),
        "{:?}",
        std::fs::read_to_string(&result.transcript_path)
    );
    let changes: Vec<(&str, ChangeKind)> = result
        .changed_files
        .iter()
        .map(|c| (c.path.as_str(), c.kind))
        .collect();
    assert_eq!(
        changes,
        vec![
            ("src/app.py", ChangeKind::Modified),
            ("src/new.py", ChangeKind::Added)
        ]
    );
    assert!(std::fs::read_to_string(wt.path.join("src/app.py"))
        .unwrap()
        .contains("\"hi \" + name"));
    assert!(std::fs::read_to_string(&result.transcript_path)
        .unwrap()
        .contains("agent-done"));
}
