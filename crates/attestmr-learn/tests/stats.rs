//! Statistics from recorded events, in text and HTML.
#![allow(clippy::unwrap_used, clippy::expect_used)] // Panicking is how a test fails.

use attestmr_core::{NewRun, Redactor, StepKind, Store};
use attestmr_learn::capture::{POSTED_EVENT, VERDICT_EVENT};
use attestmr_learn::stats::{collect, render_html, render_text};
use serde_json::json;

fn posted(id: &str, tier: &str, category: &str) -> serde_json::Value {
    json!({"finding": id, "comment_id": 1, "tier": tier, "category": category, "proof_type": "None", "reviewer": "reviewer_a",
        "model": "model-<a>", "risk_band": "low", "file": "a.py", "line": 1, "path_pattern": "*.py", "head_sha": ""})
}

#[tokio::test]
async fn stats_cover_rates_cost_and_escape_html() {
    let data = tempfile::tempdir().unwrap();
    let store = Store::open_in(data.path(), Redactor::new()).await.unwrap();
    let run = store
        .create_run(NewRun {
            repo: "/r".into(),
            base_ref: "main".into(),
            plan: vec![StepKind::Learn],
        })
        .await
        .unwrap();
    // A run without a merge request does not count.
    store
        .create_run(NewRun {
            repo: "/r".into(),
            base_ref: "main".into(),
            plan: vec![StepKind::Learn],
        })
        .await
        .unwrap();
    store
        .append_event(run.id, None, "forge.mr", &json!({"mr": {"number": 1}}))
        .await
        .unwrap();
    let (p1, p2, p3) = (
        posted("RF-1", "PROVEN", "correctness"),
        posted("RF-2", "AGREED", "style</td>"),
        posted("RF-3", "AGREED", "performance"),
    );
    for p in [&p1, &p2, &p3] {
        store
            .append_event(run.id, None, POSTED_EVENT, p)
            .await
            .unwrap();
    }
    for (p, verdict) in [(&p1, "ACCEPTED"), (&p2, "DISMISSED"), (&p3, "ACCEPTED")] {
        store
            .append_event(run.id, None, VERDICT_EVENT, &json!({"finding": p["finding"], "verdict": verdict, "reason": "r", "dismiss_reason": null, "posted": p}))
            .await
            .unwrap();
    }
    store
        .append_event(run.id, Some(StepKind::Review), "llm.usage", &json!({"provider": "p", "model": "m", "role": "reviewer_a", "input_tokens": 1, "output_tokens": 1, "cost": 1.5}))
        .await
        .unwrap();
    store
        .append_event(run.id, None, "forge.ready", &json!({}))
        .await
        .unwrap();

    let s = collect(&store, "/r", 10).await.unwrap();
    assert_eq!(s.runs.len(), 1);
    assert_eq!(s.findings_per_mr(), Some(3.0));
    assert!((s.proof_rate().unwrap() - 1.0 / 3.0).abs() < 1e-9);
    assert!((s.false_positive_rate().unwrap() - 1.0 / 3.0).abs() < 1e-9);
    assert!(s.median_time_to_ready().is_some());
    assert_eq!(s.weeks.iter().map(|w| w.accepted).sum::<u32>(), 2);
    assert!(
        s.cells.iter().all(|c| c.insufficient),
        "three verdicts are too few to judge"
    );

    let text = render_text(&s);
    assert!(
        text.contains("merge requests") && text.contains("33%"),
        "{text}"
    );
    let html = render_html(&s);
    assert!(html.starts_with("<!doctype html>"));
    assert!(
        !html.contains("style</td>") && html.contains("style&lt;/td&gt;"),
        "untrusted text is escaped"
    );
    assert!(
        !html.contains("<script") && !html.contains("http"),
        "self-contained"
    );
    assert!(html.contains("<svg"));
}

#[tokio::test]
async fn canary_results_become_a_catch_rate() {
    let dir = tempfile::tempdir().unwrap();
    let store = attestmr_core::Store::open_in(dir.path(), attestmr_core::Redactor::new())
        .await
        .unwrap();
    for (defect, caught) in [
        ("off_by_one", true),
        ("off_by_one", false),
        ("swapped_arguments", true),
        ("missing_null_check", true),
    ] {
        let run = store
            .create_run(attestmr_core::NewRun::new("/r", "main"))
            .await
            .unwrap();
        store
            .append_event(run.id, None, "canary.result", &serde_json::json!({"defect": defect, "file": "a.py", "lines": [1, 1], "caught": caught, "tier": null}))
            .await
            .unwrap();
    }
    let s = attestmr_learn::stats::collect(&store, "/r", 10)
        .await
        .unwrap();
    assert_eq!(s.canary_catch_rate().map(|(_, c, p)| (c, p)), Some((3, 4)));
    let text = attestmr_learn::stats::render_text(&s);
    assert!(text.contains("caught 3 of 4 planted bugs (75%): missing_null_check 1/1, off_by_one 1/2, swapped_arguments 1/1"), "{text}");
}
