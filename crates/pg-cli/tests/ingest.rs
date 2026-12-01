//! `proofgate ingest` → `spec show` → `comment` → `spec approve`, end to end,
//! against a mock OpenAI-compatible model server.
#![allow(clippy::unwrap_used, clippy::expect_used)] // Panicking is how a test fails.

use std::path::Path;
use std::process::{Command, Output};

use serde_json::json;
use wiremock::matchers::method;
use wiremock::{Mock, MockServer, ResponseTemplate};

fn completion(content: serde_json::Value) -> ResponseTemplate {
    ResponseTemplate::new(200).set_body_json(json!({
        "model": "mock-model",
        "choices": [{"message": {"role": "assistant", "content": content.to_string()}, "finish_reason": "stop"}],
        "usage": {"prompt_tokens": 1000, "completion_tokens": 200}
    }))
}

fn run(dir: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_proofgate"))
        .current_dir(dir)
        .env("PROOFGATE_DATA_DIR", dir.join("data"))
        .env("MOCK_KEY", "mock-secret-key-123456")
        .env_remove("PROOFGATE_DATABASE_URL")
        .args(args)
        .output()
        .unwrap()
}

fn text(o: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&o.stdout),
        String::from_utf8_lossy(&o.stderr)
    )
}

#[tokio::test]
async fn ingest_then_approve_from_a_comment() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(completion(json!({"requirements": [{
            "title_en": "Export orders", "statement": "Admins can export orders as CSV.",
            "acceptance_criteria": [{"given": "an admin", "when": "they export", "then": "a CSV downloads"}],
            "priority": "must", "sources": ["D1.B1"], "open_questions": ["Which columns?"]}]})))
        .up_to_n_times(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .respond_with(completion(json!({"items": [{"kind": "cli_command", "command": "orders export --format csv",
            "exit_codes": [{"code": 0, "meaning": "exported"}], "description": "Export orders", "requirements": ["REQ-001"]}]})))
        .mount(&server)
        .await;

    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("proofgate.toml"),
        format!(
            r#"
            [providers.mock]
            kind = "openai_compatible"
            model = "mock-model"
            base_url = "{}/v1"
            roles = ["triage"]
            api_key_env = "MOCK_KEY"
            [pricing.mock-model]
            input_per_mtok = 1.0
            output_per_mtok = 2.0
            [policy]
            spec_approvers = ["alice"]
            "#,
            server.uri()
        ),
    )
    .unwrap();
    std::fs::write(
        dir.path().join("orders.md"),
        "# Orders\n\nAdmins can export orders as CSV.\n",
    )
    .unwrap();

    let out = run(
        dir.path(),
        &["ingest", "orders.md", "--repo", ".", "--base", "main"],
    );
    assert!(out.status.success(), "{}", text(&out));
    let printed = text(&out);
    assert!(printed.contains("waiting_for_human"), "{printed}");
    let id = printed.split_whitespace().nth(1).unwrap().to_owned();

    let spec = text(&run(dir.path(), &["spec", "show", &id]));
    assert!(
        spec.contains("REQ-001 — Export orders") && spec.contains("Which columns?"),
        "{spec}"
    );

    // Comments are checked against spec_approvers; open questions block a plain approve.
    let denied = text(&run(
        dir.path(),
        &[
            "comment",
            &id,
            "--author",
            "mallory",
            "--body",
            "/proofgate approve accept-open-items",
        ],
    ));
    assert!(
        denied.contains("refused") && denied.contains("not allowed"),
        "{denied}"
    );
    let blocked = text(&run(
        dir.path(),
        &[
            "comment",
            &id,
            "--author",
            "alice",
            "--body",
            "/proofgate approve",
        ],
    ));
    assert!(
        blocked.contains("refused") && blocked.contains("unanswered"),
        "{blocked}"
    );

    let approved = run(
        dir.path(),
        &[
            "spec",
            "approve",
            &id,
            "--as",
            "alice",
            "--accept-open-items",
        ],
    );
    assert!(approved.status.success(), "{}", text(&approved));
    assert!(text(&approved).contains("spec approved by alice"));
    // Approval moves on to hidden tests, which need a test_author provider this config lacks.
    assert!(
        text(&approved).contains("step hidden_tests failed: no provider has the test_author role"),
        "{}",
        text(&approved)
    );

    let status = text(&run(dir.path(), &["run", "status", &id]));
    assert!(
        status.contains("spec_approval") && status.contains("completed"),
        "{status}"
    );
    // Two calls at 1000 input and 200 output tokens: 2 * (0.001 + 0.0004) = $0.0028.
    assert!(status.contains("cost     $0.0028"), "{status}");

    // The API key never lands in the event log.
    let events = text(&run(dir.path(), &["events", &id, "--json"]));
    assert!(
        events.contains("spec.frozen") && !events.contains("mock-secret-key"),
        "{events}"
    );
}
