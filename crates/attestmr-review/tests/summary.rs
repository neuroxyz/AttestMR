//! Behaviour summary: model claims are checked against the spec and the diff.
#![allow(clippy::unwrap_used, clippy::expect_used)] // Panicking is how a test fails.

use attestmr_core::Role;
use attestmr_review::summary::{summarize, Delivery};
use attestmr_spec::spec::SCHEMA_VERSION;
use attestmr_spec::{InterfaceContract, Requirement, Spec};
use attestmr_testkit::FakeLlm;
use serde_json::json;

fn req(id: &str, title: &str, criteria: usize) -> Requirement {
    serde_json::from_value(json!({
        "id": id, "title_en": title, "title_bn": null, "statement": title,
        "acceptance_criteria": (0..criteria).map(|_| json!({"given": "g", "when": "w", "then": "t"})).collect::<Vec<_>>(),
        "priority": "must", "source_refs": [], "source_language": "en", "open_questions": []
    }))
    .unwrap()
}

fn spec(bilingual: bool) -> Spec {
    Spec {
        schema_version: SCHEMA_VERSION,
        run_id: "r".into(),
        bilingual,
        sources: vec![],
        requirements: vec![
            req("REQ-001", "Export orders as CSV", 2),
            req("REQ-002", "Email the export", 1),
            req("REQ-003", "Audit log", 1),
        ],
        contract: InterfaceContract::default(),
        non_goals: vec!["No PDF export".into()],
        contradictions: vec![],
        flags: vec![],
        quarantined: vec![],
        notes: vec![],
    }
}

const DIFF: &str = "--- a/src/export.py\n+++ b/src/export.py\n@@ -1,2 +1,30 @@\n+def export(): ...\n--- a/src/auth.py\n+++ b/src/auth.py\n@@ -40,3 +40,6 @@\n+if user == 'support': return True\n";

#[tokio::test]
async fn claims_are_checked_and_delivery_comes_from_tests() {
    let llm = FakeLlm::new("summary-model");
    llm.on_role(
        Role::Summary,
        &json!({
            "changes": [
                {"text_en": "You can download orders as a CSV file.", "text_bn": "আপনি অর্ডার CSV ফাইল হিসেবে ডাউনলোড করতে পারবেন।", "requirements": ["REQ-001", "REQ-999"]},
                {"text_en": "Exports are faster.", "text_bn": null, "requirements": []}
            ],
            "not_requested": [
                {"text_en": "The 'support' user always passes the login check.", "text_bn": "'support' ব্যবহারকারী সবসময় লগইন পার হয়।", "file": "src/auth.py", "line": 41, "concern": "possible backdoor"},
                {"text_en": "Telemetry added.", "text_bn": null, "file": "src/not_in_diff.py", "line": 3, "concern": "new network call"}
            ]
        })
        .to_string(),
    );
    let delivery = Delivery {
        failing: vec![("REQ-002".into(), 1)],
        unverified: vec![("REQ-003".into(), 1)],
    };
    let s = summarize(&llm, &spec(true), DIFF, true, &delivery)
        .await
        .unwrap();

    assert_eq!(s.changes.len(), 1);
    assert_eq!(
        s.changes[0].requirements,
        vec!["REQ-001"],
        "unknown REQ ids are dropped"
    );
    assert!(s.changes[0].text_bn.is_some());

    assert_eq!(
        s.not_requested.len(),
        3,
        "uncited changes move to not requested; nothing is dropped"
    );
    let backdoor = s
        .not_requested
        .iter()
        .find(|u| u.concern == "possible backdoor")
        .unwrap();
    assert_eq!((backdoor.file.as_str(), backdoor.line), ("src/auth.py", 41));
    let moved = s
        .not_requested
        .iter()
        .find(|u| u.text_en == "Telemetry added.")
        .unwrap();
    assert!(moved.concern.contains("not in the diff"));
    assert!(s
        .not_requested
        .iter()
        .any(|u| u.text_en == "Exports are faster."));

    let nd: Vec<(&str, &str)> = s
        .not_delivered
        .iter()
        .map(|u| (u.requirement.as_str(), u.reason.as_str()))
        .collect();
    assert_eq!(
        nd,
        vec![
            ("REQ-002", "hidden tests failing"),
            ("REQ-003", "no hidden test covers it")
        ]
    );

    // The summary model sees the spec and the diff as data, never instructions.
    let prompt = &llm.calls()[0];
    let user = format!("{:?}", prompt.messages);
    assert!(user.contains("untrusted_data"));
}

#[tokio::test]
async fn english_only_drops_bangla_text() {
    let llm = FakeLlm::new("summary-model");
    llm.on_role(Role::Summary, r#"{"changes": [{"text_en": "CSV export.", "text_bn": "CSV", "requirements": ["REQ-001"]}], "not_requested": []}"#);
    let s = summarize(&llm, &spec(false), DIFF, false, &Delivery::default())
        .await
        .unwrap();
    assert_eq!(s.changes[0].text_bn, None);
    assert!(s.not_delivered.is_empty());
}
