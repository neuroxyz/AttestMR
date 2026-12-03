//! Review mode end to end through the binary: a change someone else wrote,
//! a mock model server, no container runtime needed (no scanners, no tests).
#![allow(clippy::unwrap_used, clippy::expect_used)] // Panicking is how a test fails.

use std::path::Path;
use std::process::{Command, Output};

use serde_json::json;
use wiremock::matchers::method;
use wiremock::{Mock, MockServer, ResponseTemplate};

fn git(dir: &Path, args: &[&str]) {
    let out = Command::new("git")
        .current_dir(dir)
        .args([
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@example.com",
            "-c",
            "commit.gpgsign=false",
        ])
        .args(args)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

fn write(dir: &Path, path: &str, text: &str) {
    let p = dir.join(path);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, text).unwrap();
}

fn run(repo: &Path, data: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_attestmr"))
        .current_dir(repo)
        .args(args)
        .env("ATTESTMR_DATA_DIR", data)
        .env("MOCK_KEY", "mock-secret-key-123456")
        .env_remove("ATTESTMR_DATABASE_URL")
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
async fn a_change_written_elsewhere_is_reviewed_without_touching_it() {
    let server = MockServer::start().await;
    // Every model call (reviewers, summary) answers: no findings.
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "id": "x", "object": "chat.completion", "model": "mock-model",
            "choices": [{"index": 0, "finish_reason": "stop",
                "message": {"role": "assistant", "content": json!({"findings": []}).to_string()}}],
            "usage": {"prompt_tokens": 1000, "completion_tokens": 200}
        })))
        .mount(&server)
        .await;

    let repo_dir = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    let r = repo_dir.path();
    git(r, &["init", "-q", "-b", "main"]);
    write(
        r,
        "attestmr.toml",
        &format!(
            r#"
            [providers.mock]
            kind = "openai_compatible"
            model = "mock-model"
            base_url = "{}/v1"
            roles = ["reviewer_a", "summary", "triage"]
            api_key_env = "MOCK_KEY"
            [security]
            images = {{}}
            "#,
            server.uri()
        ),
    );
    write(
        r,
        "shop/orders.py",
        "def order_totals(ids):\n    return []\n",
    );
    write(
        r,
        "billing/tax.py",
        "def compute_tax(amount):\n    return amount * 0.2\n",
    );
    write(
        r,
        "billing/invoice.py",
        "from billing.tax import compute_tax\n\n\ndef invoice_total(amount):\n    return amount + compute_tax(amount)\n",
    );
    git(r, &["add", "-A"]);
    git(r, &["commit", "-qm", "base"]);
    git(r, &["checkout", "-qb", "feature"]);
    write(
        r,
        "shop/orders.py",
        "def order_totals(ids):\n    totals = []\n    for i in ids:\n        order = Order.objects.get(id=i)\n        totals.append(order.total)\n    return totals\n",
    );
    write(
        r,
        "billing/tax.py",
        "def compute_vat(amount):\n    return amount * 0.2\n",
    );
    git(r, &["commit", "-qam", "totals"]);
    let before = Command::new("git")
        .current_dir(r)
        .args(["rev-parse", "feature"])
        .output()
        .unwrap();

    let out = run(
        r,
        data.path(),
        &[
            "review",
            "--base",
            "main",
            "--head",
            "feature",
            "--title",
            "Order totals",
            "--description",
            "Return the total of each order.",
        ],
    );
    let printed = text(&out);
    assert!(out.status.success(), "{printed}");
    assert!(printed.contains("Review mode"), "{printed}");
    // Removing a function its callers still use is a breaking change the
    // description did not ask for.
    assert!(
        printed.contains("BLOCKED") && printed.contains("breaking API change"),
        "{printed}"
    );
    assert!(printed.contains("Often missed in review"), "{printed}");
    assert!(
        printed.contains("a database query per loop iteration")
            && printed.contains("shop/orders.py:4"),
        "{printed}"
    );
    assert!(
        printed.contains("`compute_tax` was removed from `billing/tax.py` but is still called at `billing/invoice.py:5`"),
        "{printed}"
    );
    assert!(!printed.contains("mock-secret-key"), "{printed}");
    // Nothing was written to the branch under review.
    let after = Command::new("git")
        .current_dir(r)
        .args(["rev-parse", "feature"])
        .output()
        .unwrap();
    assert_eq!(before.stdout, after.stdout);

    // --check turns a blocked review into a failing exit.
    let checked = run(
        r,
        data.path(),
        &["review", "--base", "main", "--head", "feature", "--check"],
    );
    assert!(!checked.status.success(), "{}", text(&checked));
    assert!(text(&checked).contains("blocked:"), "{}", text(&checked));
    // A base that is not a local branch (a CI checkout's `origin/main`, or a commit).
    let main_sha = Command::new("git")
        .current_dir(r)
        .args(["rev-parse", "main"])
        .output()
        .unwrap();
    let main_sha = String::from_utf8_lossy(&main_sha.stdout).trim().to_owned();
    let by_commit = run(
        r,
        data.path(),
        &["review", "--base", &main_sha, "--head", "feature"],
    );
    assert!(by_commit.status.success(), "{}", text(&by_commit));
    assert!(
        text(&by_commit).contains("shop/orders.py:4"),
        "{}",
        text(&by_commit)
    );
    // The temporary branches the steps used are gone.
    let branches = Command::new("git")
        .current_dir(r)
        .args(["branch", "--list", "attestmr-review/*"])
        .output()
        .unwrap();
    assert!(
        branches.stdout.is_empty(),
        "{}",
        String::from_utf8_lossy(&branches.stdout)
    );
}
