//! Seeds a data directory with example runs for screenshots of the team page
//! (`attestmr serve`). Ignored by default:
//!
//!     ATTESTMR_UI_SEED_DIR=/tmp/ui-data cargo test -p attestmr-forge --test ui_seed -- --ignored
#![allow(clippy::unwrap_used, clippy::expect_used)] // Panicking is how a test fails.

mod common;

use std::sync::Arc;

use async_trait::async_trait;
use attestmr_core::config::BudgetConfig;
use attestmr_core::{
    NewRun, Pipeline, Redactor, StepContext, StepError, StepHandler, StepKind, StepOutcome,
    StepRegistry, Store,
};
use serde_json::{json, Value};

struct Fixed(StepOutcome);
#[async_trait]
impl StepHandler for Fixed {
    async fn run(&self, _: &StepContext) -> Result<StepOutcome, StepError> {
        Ok(self.0.clone())
    }
}

fn done(v: Value) -> Arc<dyn StepHandler> {
    Arc::new(Fixed(StepOutcome::Completed(v)))
}

#[tokio::test]
#[ignore = "writes example data for screenshots"]
async fn seed_example_runs() {
    let Ok(dir) = std::env::var("ATTESTMR_UI_SEED_DIR") else {
        return;
    };
    let data = std::path::PathBuf::from(dir);
    let store = Store::open_in(&data, Redactor::new()).await.unwrap();
    let plan = vec![
        StepKind::Ingest,
        StepKind::SpecApproval,
        StepKind::HiddenTests,
        StepKind::Code,
        StepKind::Test,
        StepKind::CheatCheck,
        StepKind::Security,
        StepKind::Risk,
        StepKind::Mutation,
        StepKind::Review,
    ];

    // A run that finished with findings.
    let mut reg = StepRegistry::new();
    reg.register(StepKind::Ingest, done(json!({"requirements": 2})));
    reg.register(
        StepKind::SpecApproval,
        done(json!({"approved_by": "alice"})),
    );
    reg.register(
        StepKind::HiddenTests,
        done(json!({"tests": 5, "unverified": [], "dropped": []})),
    );
    reg.register(
        StepKind::Code,
        done(
            json!({"branch": "attestmr/late-fees", "hidden_tests": "passing", "not_delivered": []}),
        ),
    );
    reg.register(
        StepKind::Test,
        done(
            json!({"passed": true, "tests_passed": true, "changed_line_coverage": {"ratio": 0.86}}),
        ),
    );
    reg.register(StepKind::CheatCheck, done(json!({"blocking": true, "findings": [
        {"kind": "TEST_SKIPPED", "file": "tests/test_fees.py", "lines": [18, 19], "severity": "high",
         "evidence": "test `test_fee_is_capped` newly disabled with `@pytest.mark.skip(reason=\"flaky\")`"},
        {"kind": "ASSERTION_WEAKENED", "file": "tests/test_core.py", "lines": [6, 6], "severity": "high",
         "evidence": "`test_total_sums_lines`: exact check `assert inv.total_cents() == 16500` became range check `assert inv.total_cents() > 0`"}]})));
    reg.register(StepKind::Security, done(json!({"findings": [
        {"id": "SEC-3f2a", "tool": "semgrep", "rule_id": "python.lang.security.audit.formatted-sql-query", "severity": "high",
         "file": "src/invoices/report.py", "line": 22, "message": "SQL built with an f-string from a request parameter",
         "cwe": "CWE-89", "help_uri": null, "status": {"state": "open"}, "triage": null}],
        "packages": [], "gate": {"blocking": true}})));
    reg.register(StepKind::Risk, done(json!({"score": 41, "route": "standard", "required_approvers": ["@finance-leads"], "changed_symbols": ["late_fee_cents"],
        "factors": [{"name": "blast_radius", "points": 9, "max": 25, "detail": "1 changed symbol; 4 callers"},
                    {"name": "sensitive_paths", "points": 15, "max": 25, "detail": "src/invoices/** is billing code"},
                    {"name": "gate_findings", "points": 12, "max": 15, "detail": "2 cheating and 1 security finding"}]})));
    reg.register(StepKind::Mutation, done(json!({"visible": {"score": 0.62, "mutants": 21, "surviving": ["fees.py:14 `//` -> `/`"]},
        "hidden": {"score": 0.9, "mutants": 21}, "sampled": false})));
    let mut proven = common::proven_finding();
    proven["members"][0]["finding"]["claim"] =
        json!("No cap: a 400-day-old invoice is charged 2% once instead of the 20% cap");
    proven["members"][0]["finding"]["expected_behaviour"] =
        json!("REQ-001: the fee never exceeds 20% of the total");
    proven["members"][0]["finding"]["location"] =
        json!({"file": "src/invoices/fees.py", "start_line": 9, "end_line": 11});
    proven["proof"]["code"] = json!("def test_fee_is_capped():\n    inv = Invoice('A-1', [Line('Design', 2, 5000)])\n    assert late_fee_cents(inv, 400) == 2000\n");
    reg.register(
        StepKind::Review,
        done(json!({"findings": [proven, common::agreed_finding()], "blocking": true})),
    );
    let pipeline = Pipeline::new(store.clone(), reg, BudgetConfig::default());
    let run = store
        .create_run(NewRun {
            repo: "/srv/repos/invoices".into(),
            base_ref: "main".into(),
            plan: plan.clone(),
        })
        .await
        .unwrap();
    let spec_dir = attestmr_spec::SpecDir::new(&data, &run.id.to_string());
    let mut spec = common::spec(&run.id.to_string());
    spec.requirements[0].title_en = "Late fee capped at 20%".into();
    spec.requirements[1].title_en = "Grace period of 3 days".into();
    spec_dir.write(&spec).unwrap();
    attestmr_spec::approve(&spec_dir, "alice", &[], true).unwrap();
    pipeline.drive(run.id).await.unwrap();

    // A run waiting for its spec to be approved.
    let mut reg = StepRegistry::new();
    reg.register(StepKind::Ingest, done(json!({"requirements": 2})));
    reg.register(
        StepKind::SpecApproval,
        Arc::new(Fixed(StepOutcome::WaitForHuman {
            reason: "spec approval".into(),
            detail: json!({}),
        })),
    );
    let pipeline = Pipeline::new(store.clone(), reg, BudgetConfig::default());
    let waiting = store
        .create_run(NewRun {
            repo: "/srv/repos/invoices".into(),
            base_ref: "main".into(),
            plan,
        })
        .await
        .unwrap();
    let mut spec = common::spec(&waiting.id.to_string());
    spec.requirements[0].title_en = "Export invoices as CSV".into();
    attestmr_spec::SpecDir::new(&data, &waiting.id.to_string())
        .write(&spec)
        .unwrap();
    pipeline.drive(waiting.id).await.unwrap();
    println!("seeded {} and {}", run.id, waiting.id);
}
