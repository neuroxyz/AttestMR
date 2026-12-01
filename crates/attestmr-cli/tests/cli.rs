//! End-to-end tests of the attestmr binary against a temporary data directory.
#![allow(clippy::unwrap_used, clippy::expect_used)] // Panicking is how a test fails.

use std::path::Path;
use std::process::{Command, Output};

use attestmr_core::config::Config;
use attestmr_core::{NewRun, Redactor, RunId, Store};

fn attestmr(dir: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_attestmr"))
        .current_dir(dir)
        .env("ATTESTMR_DATA_DIR", dir.join("data"))
        .env_remove("ATTESTMR_DATABASE_URL")
        .args(args)
        .output()
        .unwrap()
}

fn stdout(o: &Output) -> String {
    String::from_utf8_lossy(&o.stdout).into_owned()
}

fn stderr(o: &Output) -> String {
    String::from_utf8_lossy(&o.stderr).into_owned()
}

async fn seeded_run(dir: &Path) -> RunId {
    let store = Store::open_in(&dir.join("data"), Redactor::new())
        .await
        .unwrap();
    store
        .create_run(NewRun::new("/repo", "main"))
        .await
        .unwrap()
        .id
}

#[test]
fn init_writes_a_valid_config_and_refuses_to_overwrite() {
    let dir = tempfile::tempdir().unwrap();
    let first = attestmr(dir.path(), &["init"]);
    assert!(first.status.success(), "{}", stderr(&first));
    let text = std::fs::read_to_string(dir.path().join("attestmr.toml")).unwrap();
    Config::from_toml(&text).unwrap();
    assert!(text.contains("# "), "template should be commented");

    let second = attestmr(dir.path(), &["init"]);
    assert!(!second.status.success());
    assert!(stderr(&second).contains("--force"));
    assert!(attestmr(dir.path(), &["init", "--force"]).status.success());
}

#[tokio::test]
async fn status_and_events_show_the_run() {
    let dir = tempfile::tempdir().unwrap();
    let id = seeded_run(dir.path()).await.to_string();

    let status = attestmr(dir.path(), &["run", "status", &id]);
    assert!(status.status.success(), "{}", stderr(&status));
    let text = stdout(&status);
    assert!(
        text.contains("pending") && text.contains("spec_approval") && text.contains("open_mr"),
        "{text}"
    );

    let json = attestmr(dir.path(), &["run", "status", &id, "--json"]);
    let value: serde_json::Value = serde_json::from_slice(&json.stdout).unwrap();
    assert_eq!(value["steps"].as_array().unwrap().len(), 12);

    let events = attestmr(dir.path(), &["events", &id, "--json"]);
    let first: serde_json::Value =
        serde_json::from_str(stdout(&events).lines().next().unwrap()).unwrap();
    assert_eq!(first["kind"], "run.created");

    let list = attestmr(dir.path(), &["run", "list"]);
    assert!(stdout(&list).contains(&id));
}

#[tokio::test]
async fn resume_of_a_run_without_documents_fails_cleanly() {
    let dir = tempfile::tempdir().unwrap();
    let id = seeded_run(dir.path()).await.to_string();
    let out = attestmr(dir.path(), &["run", "resume", &id]);
    assert!(!out.status.success());
    assert!(stderr(&out).contains("stopped: failed"), "{}", stderr(&out));
    let status = stdout(&attestmr(dir.path(), &["run", "status", &id]));
    assert!(
        status
            .lines()
            .any(|l| l.starts_with("ingest") && l.contains("failed")),
        "{status}"
    );
}

#[test]
fn unknown_and_malformed_ids_fail_cleanly() {
    let dir = tempfile::tempdir().unwrap();
    let bad = attestmr(dir.path(), &["run", "status", "not-an-id"]);
    assert!(!bad.status.success());
    assert!(stderr(&bad).contains("not a run id"));
    let missing = attestmr(
        dir.path(),
        &["events", "0193b6a8-0000-7000-8000-000000000000"],
    );
    assert!(!missing.status.success());
    assert!(stderr(&missing).contains("not found"));
}

#[test]
fn invalid_config_is_reported() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("attestmr.toml"),
        "[sandbox]\nnetwork = true\n",
    )
    .unwrap();
    let out = attestmr(dir.path(), &["run", "list"]);
    assert!(!out.status.success());
    assert!(stderr(&out).contains("network"), "{}", stderr(&out));
}
