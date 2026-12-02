//! Proofs run by real pytest in the sandbox. Needs a container runtime and
//! network to build the image: ATTESTMR_TEST_NETWORK=1.
#![allow(clippy::unwrap_used, clippy::expect_used)] // Panicking is how a test fails.

use std::process::{Command, Stdio};

use attestmr_core::config::{ContainerRuntime, Language, SandboxConfig};
use attestmr_review::model::{ExpectedSignal, Proof, ReproFile};
use attestmr_review::verify::{ProofRunner, Revision, RunOutcome, SandboxRunner};
use attestmr_sandbox::runtime::detect;
use attestmr_sandbox::ContainerSandbox;
use attestmr_spec::hidden::TestLanguage;

#[tokio::test]
async fn real_pytest_classifies_proofs() {
    if std::env::var("ATTESTMR_TEST_NETWORK").ok().as_deref() != Some("1") {
        return eprintln!("skipping: set ATTESTMR_TEST_NETWORK=1 to run");
    }
    let rt = detect(ContainerRuntime::Auto).await.unwrap();
    let image = "attestmr-test-pytest:latest";
    let mut build = Command::new(&rt.binary)
        .args(["build", "-q", "-t", image, "-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    std::io::Write::write_all(
        &mut build.stdin.take().unwrap(),
        b"FROM python:3.13-slim\nRUN pip install --no-cache-dir 'pytest>=8,<9'\n",
    )
    .unwrap();
    assert!(build.wait().unwrap().success());
    let sb = ContainerSandbox::new(rt);
    let mut config = SandboxConfig::default();
    config.images.insert(Language::Python, image.into());

    let head = tempfile::tempdir().unwrap();
    let base = tempfile::tempdir().unwrap();
    std::fs::write(
        head.path().join("pricing.py"),
        "def price(amount, tier):\n    return amount * 0.9 if tier == 'GOLD' else amount\n",
    )
    .unwrap();
    std::fs::write(
        base.path().join("pricing.py"),
        "def price(amount, tier):\n    return amount * 0.8 if tier == 'GOLD' else amount\n",
    )
    .unwrap();
    let runner = SandboxRunner {
        sandbox: &sb,
        config: &config,
        language: TestLanguage::Python,
        head: head.path().into(),
        base: base.path().into(),
        native: None,
    };

    let good = Proof::FailingTest {
        language: "python".into(),
        code:
            "from pricing import price\n\ndef test_gold():\n    assert price(100, 'GOLD') == 80\n"
                .into(),
        path: None,
    };
    assert_eq!(
        runner.run(&good, Revision::Head).await,
        RunOutcome::Reproduced
    );
    assert_eq!(
        runner.run(&good, Revision::Base).await,
        RunOutcome::NotReproduced,
        "a regression: passes on base"
    );
    let bad_import = Proof::FailingTest {
        language: "python".into(),
        code: "from pricng import price\n\ndef test_gold():\n    assert price(100, 'GOLD') == 80\n"
            .into(),
        path: None,
    };
    assert!(
        matches!(
            runner.run(&bad_import, Revision::Head).await,
            RunOutcome::ImportError(_)
        ),
        "{:?}",
        runner.run(&bad_import, Revision::Head).await
    );
    let counter = Proof::Counterexample {
        function: "pricing.price".into(),
        input: serde_json::json!([100, "GOLD"]),
        expected: serde_json::json!(80),
        property: "gold pays 80%".into(),
    };
    assert_eq!(
        runner.run(&counter, Revision::Head).await,
        RunOutcome::Reproduced
    );
    let repro = Proof::ReproScript {
        command: "python repro.py".into(),
        files: vec![ReproFile {
            path: "repro.py".into(),
            content: "from pricing import price\nprint(price(100, 'GOLD'))\n".into(),
        }],
        expected_signal: ExpectedSignal {
            exit_code: Some(0),
            stdout_contains: Some("90.0".into()),
            stderr_contains: None,
        },
    };
    assert_eq!(
        runner.run(&repro, Revision::Head).await,
        RunOutcome::Reproduced
    );
    assert_eq!(
        runner.run(&repro, Revision::Base).await,
        RunOutcome::NotReproduced
    );
}
