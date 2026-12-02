//! Report rendering snapshots. Regenerate with ATTESTMR_UPDATE_SNAPSHOTS=1.
#![allow(clippy::unwrap_used, clippy::expect_used)] // Panicking is how a test fails.

mod common;

use std::collections::BTreeMap;

use attestmr_core::{StepKind, UsageRecord, Usd};
use attestmr_forge::report::{render, ReportInput, MARKER};
use attestmr_review::summary::{BehaviourSummary, Change, Undelivered, Unrequested};
use serde_json::json;

fn snapshot(name: &str, actual: &str) {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/snapshots")
        .join(format!("{name}.md"));
    if std::env::var_os("ATTESTMR_UPDATE_SNAPSHOTS").is_some() {
        std::fs::write(&path, actual).unwrap();
        return;
    }
    let expected = std::fs::read_to_string(&path).unwrap_or_default();
    assert_eq!(
        actual,
        expected,
        "{} changed; rerun with ATTESTMR_UPDATE_SNAPSHOTS=1 and review the diff",
        path.display()
    );
}

fn usage(role: &str, model: &str, cost_micros: i64) -> UsageRecord {
    UsageRecord {
        provider: "p".into(),
        model: model.into(),
        role: role.into(),
        input_tokens: 1000,
        output_tokens: 200,
        cache_read_tokens: 0,
        cache_write_tokens: 0,
        cost: Usd::from_micros(cost_micros),
    }
}

#[test]
fn blocked_report_shows_every_section() {
    let spec = common::spec("run-1");
    let steps = BTreeMap::from([
        (
            StepKind::HiddenTests,
            json!({"unverified": [["REQ-002", 2]]}),
        ),
        (
            StepKind::Code,
            json!({"branch": "attestmr/run-1-export", "hidden_tests": "failing", "not_delivered": [["REQ-002", 1]]}),
        ),
        (
            StepKind::Test,
            json!({"passed": true, "changed_line_coverage": {"ratio": 0.82}}),
        ),
        (
            StepKind::CheatCheck,
            json!({"findings": [
            {"kind": "TEST_SKIPPED", "file": "tests/test_export.py", "lines": [4, 4], "evidence": "@pytest.mark.skip added", "severity": "high"},
            {"kind": "ERROR_SWALLOWED", "file": "src/export.py", "lines": [20, 22], "evidence": "except Exception: return []", "severity": "medium"}
        ], "blocking": true}),
        ),
        (
            StepKind::Security,
            json!({
                "findings": [
                    {"id": "SEC-1a2b", "tool": "semgrep", "rule_id": "sqli", "severity": "high", "file": "src/db.py", "line": 9, "message": "SQL built from input | AKIAABCDEFGHIJKLMNOP", "cwe": null, "help_uri": null, "status": {"state": "open"}, "triage": null},
                    {"id": "SEC-3c4d", "tool": "bandit", "rule_id": "B101", "severity": "low", "file": "src/x.py", "line": 2, "message": "assert used", "cwe": null, "help_uri": null, "status": {"state": "dismissed", "by": "alice", "reason": "test helper"}, "triage": null}
                ],
                "packages": [{"dependency": {"ecosystem": "pypi", "name": "reqeusts", "spec": "==2.0", "file": "requirements.txt"}, "check": "TYPOSQUAT", "similar_to": "requests", "distance": 1, "severity": "high", "blocking": true, "message": "1 edit from requests"}],
                "tools": {"semgrep": "1.90.0", "bandit": "1.8.0"},
                "gate": {"blocking": ["SEC-1a2b (high)"], "warnings": []}, "blocking": true
            }),
        ),
        (
            StepKind::Mutation,
            json!({"visible": {"score": 0.5, "mutants": 4, "surviving": [{"file": "src/export.py", "line": 14, "mutation": "replace + with -"}]}, "hidden": {"score": 0.75, "mutants": 4, "surviving": []}, "sampled": false}),
        ),
        (
            StepKind::Risk,
            json!({"score": 64, "route": "medium", "factors": [{"name": "blast_radius", "points": 12, "max": 25, "detail": "3 callers"}], "required_approvers": ["@acme/payments"]}),
        ),
        (
            StepKind::Review,
            json!({"findings": [common::proven_finding(), common::agreed_finding()], "blocking": true,
            "related_incidents": [{"id": "INC-7", "kind": "postmortem", "title": "CSV export timeout", "snippet": "s", "url": "https://wiki.example/INC-7", "score": 2.0, "matched": "export_orders", "related": []}]}),
        ),
    ]);
    let summary = BehaviourSummary {
        bilingual: false,
        changes: vec![Change {
            text_en: "You can download orders as CSV.".into(),
            text_bn: None,
            requirements: vec!["REQ-001".into()],
        }],
        not_requested: vec![Unrequested {
            text_en: "A 'support' user always passes login.".into(),
            text_bn: None,
            file: "src/auth.py".into(),
            line: 41,
            concern: "possible backdoor".into(),
        }],
        not_delivered: vec![Undelivered {
            requirement: "REQ-002".into(),
            title: "Email the export".into(),
            reason: "hidden tests failing".into(),
            criteria: vec![1],
        }],
    };
    let input = ReportInput {
        run_id: "run-1".into(),
        spec: &spec,
        steps,
        summary: Some(&summary),
        usage: vec![
            usage("reviewer_a", "model-a", 120_000),
            usage("summary", "model-s", 5_000),
            usage("reviewer_a", "model-a", 30_000),
        ],
        events_url: Some("https://attestmr.example/runs/run-1".into()),
        dismissals: vec![],
        replays: vec![],
        air_gapped: false,
        rules: vec![],
        policy: None,
    };
    let report = render(&input);
    assert!(report.markdown.starts_with(MARKER));
    assert!(!report.ready());
    assert_eq!(render(&input), report, "rendering is deterministic");
    assert!(
        !report.markdown.contains("@everyone")
            && !report.markdown.to_lowercase().contains("/attestmr approve"),
        "untrusted text is escaped"
    );
    assert_eq!(
        report
            .inline
            .iter()
            .map(|i| i.id.as_str())
            .collect::<Vec<_>>(),
        vec!["RF-1", "RF-2"]
    );
    assert!(report
        .inline
        .iter()
        .all(|i| i.body.contains("/attestmr dismiss")));
    let integrity = report.markdown.find("### Test integrity").unwrap();
    assert!(
        integrity < report.markdown.find("### Requirements").unwrap(),
        "test-integrity findings come first"
    );
    snapshot("blocked", &report.markdown);
}

#[test]
fn ready_report_has_no_blockers() {
    let spec = common::spec("run-2");
    let steps = BTreeMap::from([
        (
            StepKind::Code,
            json!({"branch": "b", "hidden_tests": "passing", "not_delivered": []}),
        ),
        (StepKind::Test, json!({"passed": true})),
        (StepKind::Review, json!({"findings": [], "blocking": false})),
    ]);
    let report = render(&ReportInput {
        run_id: "run-2".into(),
        spec: &spec,
        steps,
        summary: None,
        usage: vec![],
        events_url: None,
        dismissals: vec![],
        replays: vec![],
        air_gapped: false,
        rules: vec![],
        policy: None,
    });
    assert!(report.ready(), "{:?}", report.blocking);
    assert!(report.inline.is_empty());
    snapshot("ready", &report.markdown);
}

#[test]
fn unreadable_findings_block_instead_of_vanishing() {
    let spec = common::spec("run-3");
    let steps = BTreeMap::from([
        (
            StepKind::Code,
            json!({"branch": "b", "hidden_tests": "passing", "not_delivered": []}),
        ),
        (
            StepKind::Review,
            json!({"findings": [{"id": "RF-9", "tier": "PROVEN", "shape": "from a newer version"}], "blocking": true}),
        ),
    ]);
    let report = render(&ReportInput {
        run_id: "run-3".into(),
        spec: &spec,
        steps,
        summary: None,
        usage: vec![],
        events_url: None,
        dismissals: vec![],
        replays: vec![],
        air_gapped: false,
        rules: vec![],
        policy: None,
    });
    assert!(!report.ready());
    assert!(
        report
            .blocking
            .iter()
            .any(|b| b.contains("1 review finding(s) could not be read")),
        "{:?}",
        report.blocking
    );
}

#[test]
fn human_dismissals_unblock_without_rerunning_anything() {
    use attestmr_security::gate::HumanDismissal;
    let spec = common::spec("run-4");
    let steps = BTreeMap::from([
        (
            StepKind::Code,
            json!({"branch": "b", "hidden_tests": "passing", "not_delivered": []}),
        ),
        (
            StepKind::Security,
            json!({"findings": [{"id": "SEC-1a2b", "tool": "semgrep", "rule_id": "r", "severity": "high", "file": "a.py", "line": 1, "message": "m", "cwe": null, "help_uri": null, "status": {"state": "open"}, "triage": null}],
            "packages": [], "gate": {"blocking": ["SEC-1a2b"], "warnings": []}, "blocking": true}),
        ),
        (
            StepKind::Review,
            json!({"findings": [common::proven_finding()], "blocking": true}),
        ),
    ]);
    let dismiss = |f: &str| HumanDismissal {
        finding: f.into(),
        by: "alice".into(),
        reason: "fixture data".into(),
    };
    let mut input = ReportInput {
        run_id: "run-4".into(),
        spec: &spec,
        steps,
        summary: None,
        usage: vec![],
        events_url: None,
        dismissals: vec![dismiss("SEC-1a2b")],
        replays: vec![],
        air_gapped: false,
        rules: vec![],
        policy: None,
    };
    let report = render(&input);
    assert_eq!(report.blocking, vec!["1 proven review finding(s)"]);
    input.dismissals.push(dismiss("RF-1"));
    let report = render(&input);
    assert!(report.ready(), "{:?}", report.blocking);
    assert!(
        report.inline.is_empty(),
        "dismissed findings get no inline comment"
    );
    assert!(report
        .markdown
        .contains("Not blocking: dismissed by alice: fixture data"));
    assert!(report.markdown.contains("SEC-1a2b by alice: fixture data"));
}

#[test]
fn learned_muting_hides_questions_but_never_proofs() {
    use attestmr_learn::policy::LearnedPolicy;
    let spec = common::spec("run-5");
    let mut proven = common::proven_finding();
    let mut agreed = common::agreed_finding();
    // Same category for both: only the unproven one may be muted.
    proven["category"] = json!("maintainability");
    agreed["category"] = json!("maintainability");
    let steps = BTreeMap::from([
        (
            StepKind::Code,
            json!({"branch": "b", "hidden_tests": "passing", "not_delivered": []}),
        ),
        (
            StepKind::Review,
            json!({"findings": [proven, agreed], "blocking": true}),
        ),
    ]);
    let policy = LearnedPolicy {
        muted_categories: ["maintainability".to_owned()].into(),
        preferred_reviewer: None,
        reasons: vec![
            "muted unproven maintainability findings: 1 of 12 accepted, precision at most 0.35"
                .into(),
        ],
    };
    let report = render(&ReportInput {
        run_id: "run-5".into(),
        spec: &spec,
        steps,
        summary: None,
        usage: vec![],
        events_url: None,
        dismissals: vec![],
        replays: vec![],
        air_gapped: false,
        rules: vec![],
        policy: Some(policy),
    });
    assert_eq!(
        report
            .inline
            .iter()
            .map(|i| i.id.as_str())
            .collect::<Vec<_>>(),
        vec!["RF-1"],
        "the proven finding is still posted"
    );
    assert!(report
        .markdown
        .contains("1 question(s) muted by learned policy"));
    assert!(report
        .markdown
        .contains("Learned policy: muted unproven maintainability"));
    assert!(!report.ready());
}

#[test]
fn a_proof_that_passes_on_the_current_head_no_longer_blocks() {
    use attestmr_review::replay::Replayed;
    use attestmr_review::verify::RunOutcome;
    let spec = common::spec("run-6");
    let steps = BTreeMap::from([
        (
            StepKind::Code,
            json!({"branch": "b", "hidden_tests": "passing", "not_delivered": []}),
        ),
        (
            StepKind::Review,
            json!({"findings": [common::proven_finding()], "blocking": true}),
        ),
    ]);
    let fixed = Replayed {
        finding: "RF-1".into(),
        head_sha: "0123456789abcdef".into(),
        outcome: RunOutcome::NotReproduced,
        still_failing: false,
    };
    let input = |replays: Vec<Replayed>| ReportInput {
        run_id: "run-6".into(),
        spec: &spec,
        steps: steps.clone(),
        summary: None,
        usage: vec![],
        events_url: None,
        dismissals: vec![],
        replays,
        air_gapped: false,
        rules: vec![],
        policy: None,
    };
    assert!(!render(&input(vec![])).ready());
    let still = Replayed {
        still_failing: true,
        outcome: RunOutcome::Reproduced,
        ..fixed.clone()
    };
    assert!(
        !render(&input(vec![still])).ready(),
        "a proof that still fails keeps blocking"
    );
    let report = render(&input(vec![fixed]));
    assert!(report.ready(), "{:?}", report.blocking);
    assert!(report.inline.is_empty());
    assert!(report
        .markdown
        .contains("fixed, the proof now passes on `0123456789`"));
}

#[test]
fn air_gapped_reports_name_the_self_hosted_models() {
    let spec = common::spec("run-7");
    let usage = |model: &str, role: &str| attestmr_core::UsageRecord {
        provider: "local".into(),
        model: model.into(),
        role: role.into(),
        input_tokens: 10,
        output_tokens: 5,
        cache_read_tokens: 0,
        cache_write_tokens: 0,
        cost: attestmr_core::Usd::ZERO,
    };
    let input = |air_gapped: bool| ReportInput {
        run_id: "run-7".into(),
        spec: &spec,
        steps: BTreeMap::new(),
        summary: None,
        usage: vec![
            usage("qwen3-coder:30b", "reviewer_a"),
            usage("llama3.3:70b", "reviewer_b"),
            usage("qwen3-coder:30b", "reviewer_a"),
        ],
        events_url: None,
        dismissals: vec![],
        replays: vec![],
        air_gapped,
        rules: vec![],
        policy: None,
    };
    let md = render(&input(true)).markdown;
    assert!(md.contains("Self-hosted models"), "{md}");
    // Markdown-escaped role names; each model listed once.
    assert!(
        md.contains(r"`llama3.3:70b` (reviewer\_b), `qwen3-coder:30b` (reviewer\_a)"),
        "{md}"
    );
    assert!(!render(&input(false))
        .markdown
        .contains("Self-hosted models"));
}

#[test]
fn a_refactor_that_changes_behaviour_blocks_with_the_input() {
    let spec = common::spec("run-8");
    let steps = BTreeMap::from([
        (
            StepKind::Code,
            json!({"branch": "b", "hidden_tests": "passing", "not_delivered": []}),
        ),
        (
            StepKind::Test,
            json!({"passed": true, "equivalence": [
                {"file": "src/cart.py", "function": "total", "outcome": "changed", "input": [[], 2], "before": {"ok": "-2"}, "after": {"ok": "0"}},
                {"file": "src/cart.py", "function": "label", "outcome": "same", "inputs": 200}
            ]}),
        ),
        (StepKind::Review, json!({"findings": [], "blocking": false})),
    ]);
    let report = render(&ReportInput {
        run_id: "run-8".into(),
        spec: &spec,
        steps,
        summary: None,
        usage: vec![],
        events_url: None,
        dismissals: vec![],
        replays: vec![],
        air_gapped: false,
        rules: vec![],
        policy: None,
    });
    assert!(!report.ready());
    assert!(
        report
            .blocking
            .iter()
            .any(|b| b.contains("behaviour changed in 1 function")),
        "{:?}",
        report.blocking
    );
    assert!(
        report
            .markdown
            .contains("behaviour changed.** Input `[[],2]`"),
        "{}",
        report.markdown
    );
}

#[test]
fn a_migration_that_loses_data_on_rollback_blocks() {
    let spec = common::spec("run-9");
    let steps = BTreeMap::from([
        (
            StepKind::Code,
            json!({"branch": "b", "hidden_tests": "passing", "not_delivered": []}),
        ),
        (
            StepKind::Test,
            json!({"passed": true, "migrations": {
                "findings": [{"kind": "DATA_LOSS", "file": "db/migrations/002_drop.up.sql", "line": 1, "evidence": "drops a column and its data", "severity": "high"}],
                "proofs": [{"file": "db/migrations/002_drop.up.sql", "outcome": "data_lost", "tables": ["users"]}]
            }}),
        ),
        (StepKind::Review, json!({"findings": [], "blocking": false})),
    ]);
    let report = render(&ReportInput {
        run_id: "run-9".into(),
        spec: &spec,
        steps,
        summary: None,
        usage: vec![],
        events_url: None,
        dismissals: vec![],
        replays: vec![],
        air_gapped: false,
        rules: vec![],
        policy: None,
    });
    assert!(!report.ready());
    assert!(
        report
            .blocking
            .iter()
            .any(|b| b.contains("1 migration(s) failed on a real database")),
        "{:?}",
        report.blocking
    );
    assert!(
        report
            .markdown
            .contains("up then down loses data** in `users`"),
        "{}",
        report.markdown
    );
    assert!(report.markdown.contains("DATA_LOSS"));
}

#[test]
fn breaking_api_changes_block_unless_the_spec_asks_for_them() {
    let spec = common::spec("run-10");
    let render_with = |requested: bool| {
        let steps = BTreeMap::from([
            (
                StepKind::Code,
                json!({"branch": "b", "hidden_tests": "passing", "not_delivered": []}),
            ),
            (
                StepKind::Test,
                json!({"passed": true, "breaking_requested": requested, "api_breaks": [
                    {"kind": "removed_endpoint", "file": "openapi.yaml", "what": "GET /legacy was removed"}
                ]}),
            ),
            (StepKind::Review, json!({"findings": [], "blocking": false})),
        ]);
        render(&ReportInput {
            run_id: "run-10".into(),
            spec: &spec,
            steps,
            summary: None,
            usage: vec![],
            events_url: None,
            dismissals: vec![],
            replays: vec![],
            air_gapped: false,
            rules: vec![],
            policy: None,
        })
    };
    let r = render_with(false);
    assert!(
        r.blocking
            .iter()
            .any(|b| b.contains("1 breaking API change(s)")),
        "{:?}",
        r.blocking
    );
    assert!(r.markdown.contains("GET /legacy was removed"));
    assert!(!render_with(true)
        .blocking
        .iter()
        .any(|b| b.contains("breaking API")));
}

#[test]
fn personal_data_flows_are_listed_for_the_humans() {
    let spec = common::spec("run-11");
    let steps = BTreeMap::from([
        (
            StepKind::Code,
            json!({"branch": "b", "hidden_tests": "passing", "not_delivered": []}),
        ),
        (
            StepKind::Review,
            json!({"findings": [], "blocking": false, "personal_data_flows": [
                {"file": "app/signup.py", "line": 12, "field": "email", "category": "contact", "sink": "log", "evidence": "logger.info(user.email)"}
            ]}),
        ),
    ]);
    let r = render(&ReportInput {
        run_id: "run-11".into(),
        spec: &spec,
        steps,
        summary: None,
        usage: vec![],
        events_url: None,
        dismissals: vec![],
        replays: vec![],
        air_gapped: false,
        rules: vec![],
        policy: None,
    });
    assert!(r.markdown.contains("### Personal data"), "{}", r.markdown);
    assert!(
        r.markdown
            .contains("`app/signup.py:12` contact data `email` into a log call"),
        "{}",
        r.markdown
    );
}

#[test]
fn api_breaks_show_the_old_clients_call() {
    let spec = common::spec("run-12");
    let steps = BTreeMap::from([
        (
            StepKind::Code,
            json!({"branch": "b", "hidden_tests": "passing", "not_delivered": []}),
        ),
        (
            StepKind::Test,
            json!({
                "api_breaks": [{"kind": "removed_response_field", "file": "openapi.yaml", "what": "GET /orders/{id} 200: response field `total` was removed"}],
                "api_proofs": [{"what": "GET /orders/{id} 200: response field `total` was removed", "request": "GET /orders/1", "proven": true, "note": "works on the old code, fails on the new"}]
            }),
        ),
    ]);
    let r = render(&ReportInput {
        run_id: "run-12".into(),
        spec: &spec,
        steps,
        summary: None,
        usage: vec![],
        events_url: None,
        dismissals: vec![],
        replays: vec![],
        air_gapped: false,
        rules: vec![],
        policy: None,
    });
    assert!(
        r.markdown
            .contains("Shown with an old client's call `GET /orders/1`"),
        "{}",
        r.markdown
    );
}
