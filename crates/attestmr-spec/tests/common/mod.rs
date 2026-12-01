//! Shared fixtures for hidden-test integration tests.
#![allow(dead_code, clippy::unwrap_used, clippy::expect_used)]

use attestmr_sandbox::{Output, SandboxSpec};
use attestmr_spec::spec::SCHEMA_VERSION;
use attestmr_spec::*;
use attestmr_testkit::FakeSandbox;

pub fn spec() -> Spec {
    let contract: InterfaceContract = serde_json::from_value(serde_json::json!({"items": [
        {"kind": "function", "module": "leave.service", "name": "submit_request",
         "signature": "def submit_request(employee_id: int, days: int) -> str", "params": [], "returns": "str",
         "description": "Submit a request; returns its status", "requirements": ["REQ-001"]}
    ]}))
    .unwrap();
    Spec {
        schema_version: SCHEMA_VERSION,
        run_id: "run-h".into(),
        bilingual: false,
        sources: vec![],
        requirements: vec![Requirement {
            id: "REQ-001".into(),
            title_en: "Submit leave".into(),
            title_bn: None,
            statement: "Employees submit leave requests, which start as pending.".into(),
            acceptance_criteria: vec![
                Criterion {
                    given: "an employee".into(),
                    when: "they submit 3 days".into(),
                    then: "the status is pending".into(),
                },
                Criterion {
                    given: "an employee".into(),
                    when: "they submit 0 days".into(),
                    then: "a ValueError is raised".into(),
                },
            ],
            priority: Priority::Must,
            source_refs: vec![],
            source_language: SourceLanguage::En,
            open_questions: vec![],
        }],
        contract,
        non_goals: vec![],
        contradictions: vec![],
        flags: vec![],
        quarantined: vec![],
        notes: vec![],
    }
}

pub fn good_test() -> String {
    "from leave.service import submit_request\n\ndef test_req001_c1_starts_pending():\n    assert submit_request(7, 3) == 'pending'\n".into()
}

pub fn draft(criterion: usize, slug: &str, code: &str) -> serde_json::Value {
    serde_json::json!({"criterion": criterion, "slug": slug, "code": code})
}

/// Imitates pytest on the stubs: `assert True` passes, a test importing a
/// module outside the contract is not collected, anything else fails with the
/// stub's NotImplementedError.
pub fn fake_pytest(sandbox: &FakeSandbox) {
    // The framework is "missing", so it gets installed with registry access.
    sandbox.on("import pytest", FakeSandbox::fail(1, ""));
    sandbox.on("pip install", FakeSandbox::ok(""));
    sandbox.on_fn("pytest", |spec: &SandboxSpec| -> Output {
        let dir = spec.workdir.join(".attestmr_hidden");
        let mut cases = String::new();
        for entry in std::fs::read_dir(&dir).unwrap().flatten() {
            let name = entry.file_name().to_string_lossy().to_string();
            if !name.starts_with("test_") {
                continue;
            }
            let key = name.trim_end_matches(".py");
            let code = std::fs::read_to_string(entry.path()).unwrap();
            if code.contains("import not_in_contract") {
                continue;
            }
            if code.contains("assert True") {
                cases.push_str(&format!(r#"<testcase classname="{key}" name="{key}"/>"#));
            } else {
                cases.push_str(&format!(r#"<testcase classname="{key}" name="{key}"><failure message="NotImplementedError: contract stub">trace</failure></testcase>"#));
            }
        }
        std::fs::write(spec.workdir.join(".pg-junit.xml"), format!("<testsuites><testsuite>{cases}</testsuite></testsuites>")).unwrap();
        FakeSandbox::fail(1, "")
    });
}
