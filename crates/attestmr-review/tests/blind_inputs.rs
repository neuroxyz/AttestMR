//! Reviewer inputs carry the change, never the coder's story.
#![allow(clippy::unwrap_used, clippy::expect_used)] // Panicking is how a test fails.

use attestmr_review::inputs::related_context;
use attestmr_review::{render, ReviewInput};
use attestmr_spec::spec::SCHEMA_VERSION;
use attestmr_spec::{InterfaceContract, Spec};

#[test]
fn context_has_definitions_and_callers_and_no_transcript() {
    let head = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(head.path().join("src")).unwrap();
    std::fs::create_dir_all(head.path().join("tests")).unwrap();
    std::fs::write(head.path().join("src/cart.py"), "def unrelated():\n    return 0\n\n\ndef total(items):\n    return sum(i.price for i in items)\n").unwrap();
    std::fs::write(head.path().join("src/checkout.py"), "from src.cart import total\n\ndef pay(cart):\n    amount = total(cart.items)\n    return amount\n").unwrap();
    std::fs::write(
        head.path().join("tests/test_cart.py"),
        "def test_total():\n    assert total([]) == 0\n",
    )
    .unwrap();
    // Data-directory artefacts the reviewer must never see live elsewhere; put a
    // marker in a file the reviewer has no reason to read.
    let mut changed = attestmr_analysis::diff::ChangedLines::default();
    changed.files.insert("src/cart.py".into(), [6].into());
    let (context, tests) = related_context(head.path(), &changed, 10_000);
    assert!(
        context.contains("def total(items):") && !context.contains("def unrelated"),
        "{context}"
    );
    assert!(
        context.contains("src/checkout.py:4 amount = total(cart.items)"),
        "{context}"
    );
    assert!(tests.contains("tests/test_cart.py:2"), "{tests}");

    let spec = Spec {
        schema_version: SCHEMA_VERSION,
        run_id: "r".into(),
        bilingual: false,
        sources: vec![],
        requirements: vec![],
        contract: InterfaceContract::default(),
        non_goals: vec![],
        contradictions: vec![],
        flags: vec![],
        quarantined: vec![],
        notes: vec![],
    };
    let input = ReviewInput {
        spec,
        diff: "+    return sum(...)".into(),
        context,
        visible_tests: tests,
        prior_findings: "[]".into(),
        history_notes: "[]".into(),
        conventions: vec![],
        proof_guidance: None,
        repository_map: String::new(),
    };
    let (system, user) = render(&input);
    let all = format!("{system}{user}");
    for forbidden in [
        "TASK.md",
        "transcript",
        "claude_code",
        "codex",
        "opencode",
        "attempt-1",
    ] {
        assert!(
            !all.contains(forbidden),
            "reviewer prompt mentions {forbidden}"
        );
    }
    assert!(user.contains("source=\"diff\"") && system.contains("FailingTest"));

    // Approved conventions reach reviewers, as data.
    let mut with = input.clone();
    with.conventions = vec!["[correctness] broad except is allowed in CLI entry points".into()];
    let (_, user) = render(&with);
    assert!(
        user.contains("broad except is allowed in CLI entry points")
            && user.contains("repository conventions")
    );
}
