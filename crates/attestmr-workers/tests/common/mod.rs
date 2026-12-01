#![allow(dead_code, clippy::unwrap_used, clippy::expect_used)]

use std::path::Path;
use std::process::Command;

use attestmr_core::config::{AgentConfig, AgentKind};
use attestmr_spec::spec::SCHEMA_VERSION;
use attestmr_spec::*;

pub fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .current_dir(dir)
        .args([
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@example.com",
            "-c",
            "core.hooksPath=/dev/null",
            "-c",
            "commit.gpgsign=false",
        ])
        .args(args)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).into_owned()
}

pub fn repo() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    git(dir.path(), &["init", "-q", "-b", "main"]);
    std::fs::create_dir_all(dir.path().join("src")).unwrap();
    std::fs::write(
        dir.path().join("src/app.py"),
        "def hello():\n    return 'hi'\n",
    )
    .unwrap();
    git(dir.path(), &["add", "-A"]);
    git(dir.path(), &["commit", "-qm", "init"]);
    dir
}

pub fn agent(kind: AgentKind) -> AgentConfig {
    AgentConfig {
        kind,
        image: "agent:latest".into(),
        model: Some("model-x".into()),
        api_key_env: None,
        endpoints: vec![],
        timeout_secs: 600,
        max_turns: Some(40),
        max_budget_usd: Some(5.0),
        command: vec![],
        codex_sandbox: None,
        auth: Default::default(),
        opencode_config: None,
    }
}

pub fn spec() -> Spec {
    Spec {
        schema_version: SCHEMA_VERSION,
        run_id: "r".into(),
        bilingual: false,
        sources: vec![],
        requirements: vec![Requirement {
            id: "REQ-001".into(),
            title_en: "Greet by name".into(),
            title_bn: None,
            statement: "hello(name) returns a greeting.".into(),
            acceptance_criteria: vec![Criterion {
                given: "a name".into(),
                when: "hello is called".into(),
                then: "it returns 'hi <name>'".into(),
            }],
            priority: Priority::Must,
            source_refs: vec![],
            source_language: SourceLanguage::En,
            open_questions: vec![],
        }],
        contract: InterfaceContract::default(),
        non_goals: vec!["Localisation".into()],
        contradictions: vec![],
        flags: vec![],
        quarantined: vec![],
        notes: vec![],
    }
}
