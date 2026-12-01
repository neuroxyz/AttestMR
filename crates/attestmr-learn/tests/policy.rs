//! Learned policies: muting, reviewer preference and conventions.
#![allow(clippy::unwrap_used, clippy::expect_used)] // Panicking is how a test fails.

use attestmr_core::config::LearnPolicy;
use attestmr_learn::conventions::{propose, ConventionStore, Status};
use attestmr_learn::policy::derive;
use attestmr_learn::precision::by_cell;
use attestmr_learn::verdict::{Posted, Verdict, VerdictRecord};

fn v(
    n: usize,
    tier: &str,
    category: &str,
    reviewer: &str,
    verdict: Verdict,
    reason: Option<&str>,
) -> VerdictRecord {
    VerdictRecord {
        finding: format!("RF-{n}"),
        verdict,
        reason: "r".into(),
        dismiss_reason: reason.map(String::from),
        posted: Posted {
            finding: format!("RF-{n}"),
            comment_id: n as u64,
            tier: tier.into(),
            category: category.into(),
            proof_type: "None".into(),
            reviewer: reviewer.into(),
            model: format!("model-{reviewer}"),
            risk_band: "medium".into(),
            file: "a.py".into(),
            line: 1,
            path_pattern: "*.py".into(),
            head_sha: String::new(),
        },
    }
}

fn many(
    start: usize,
    count: usize,
    tier: &str,
    category: &str,
    reviewer: &str,
    verdict: Verdict,
) -> Vec<VerdictRecord> {
    (start..start + count)
        .map(|n| v(n, tier, category, reviewer, verdict, None))
        .collect()
}

#[test]
fn low_precision_mutes_agreed_but_never_proven() {
    let mut all = Vec::new();
    // Style questions: 1 of 12 accepted. Proven correctness findings: all dismissed.
    all.extend(many(
        0,
        1,
        "AGREED",
        "maintainability",
        "reviewer_a",
        Verdict::Accepted,
    ));
    all.extend(many(
        1,
        11,
        "AGREED",
        "maintainability",
        "reviewer_a",
        Verdict::Dismissed,
    ));
    all.extend(many(
        100,
        12,
        "PROVEN",
        "correctness",
        "reviewer_a",
        Verdict::Dismissed,
    ));
    // Too few verdicts to judge performance.
    all.extend(many(
        200,
        5,
        "AGREED",
        "performance",
        "reviewer_a",
        Verdict::Dismissed,
    ));
    let p = derive(&all, &LearnPolicy::default());
    assert_eq!(
        p.muted_categories.iter().collect::<Vec<_>>(),
        vec!["maintainability"]
    );
    assert!(p.mutes("AGREED", "maintainability"));
    assert!(
        !p.mutes("PROVEN", "maintainability"),
        "PROVEN is never muted"
    );
    assert!(!p.mutes("PROVEN", "correctness"));
    assert!(
        !p.mutes("AGREED", "performance"),
        "cells under the minimum are not used"
    );

    let off = LearnPolicy {
        enabled: false,
        ..LearnPolicy::default()
    };
    assert!(derive(&all, &off).is_empty());

    let cells = by_cell(&all, 10);
    let perf = cells
        .iter()
        .find(|c| c.key.category == "performance")
        .unwrap();
    assert!(perf.insufficient);
    let style = cells
        .iter()
        .find(|c| c.key.category == "maintainability")
        .unwrap();
    assert_eq!((style.accepted, style.dismissed), (1, 11));
}

#[test]
fn reviewer_preferred_only_when_clearly_better() {
    let mut all = many(
        0,
        18,
        "AGREED",
        "correctness",
        "reviewer_b",
        Verdict::Accepted,
    );
    all.extend(many(
        50,
        2,
        "AGREED",
        "correctness",
        "reviewer_b",
        Verdict::Dismissed,
    ));
    all.extend(many(
        100,
        4,
        "AGREED",
        "correctness",
        "reviewer_a",
        Verdict::Accepted,
    ));
    all.extend(many(
        150,
        16,
        "AGREED",
        "correctness",
        "reviewer_a",
        Verdict::Dismissed,
    ));
    assert_eq!(
        derive(&all, &LearnPolicy::default())
            .preferred_reviewer
            .as_deref(),
        Some("reviewer_b")
    );
    let close = [
        many(0, 6, "AGREED", "c", "reviewer_a", Verdict::Accepted),
        many(10, 5, "AGREED", "c", "reviewer_a", Verdict::Dismissed),
        many(20, 5, "AGREED", "c", "reviewer_b", Verdict::Accepted),
        many(30, 6, "AGREED", "c", "reviewer_b", Verdict::Dismissed),
    ]
    .concat();
    assert_eq!(
        derive(&close, &LearnPolicy::default()).preferred_reviewer,
        None,
        "overlapping intervals pick nobody"
    );
}

#[test]
fn conventions_need_approval_before_reviewers_see_them() {
    let reasons = [
        "We allow broad except in CLI entry points",
        "broad except is allowed in CLI entry points",
        "CLI entry points may use a broad except",
        "unrelated: generated file",
    ];
    let verdicts: Vec<VerdictRecord> = reasons
        .iter()
        .enumerate()
        .map(|(i, r)| {
            v(
                i,
                "AGREED",
                "correctness",
                "reviewer_a",
                Verdict::Dismissed,
                Some(r),
            )
        })
        .collect();
    let proposals = propose(&verdicts, 3);
    assert_eq!(proposals.len(), 1, "{proposals:?}");
    assert_eq!(proposals[0].support, 3);

    let data = tempfile::tempdir().unwrap();
    let repo = tempfile::tempdir().unwrap();
    let store = ConventionStore::new(data.path(), repo.path());
    let all = store.refresh(proposals.clone()).unwrap();
    assert_eq!(all[0].status, Status::Proposed);
    assert!(
        store.active().unwrap().is_empty(),
        "proposals never reach reviewers"
    );

    store.decide(&all[0].id, true, "alice").unwrap();
    assert_eq!(store.active().unwrap().len(), 1);
    // A refresh keeps the decision.
    store.refresh(proposals).unwrap();
    assert!(matches!(
        store.load().unwrap()[0].status,
        Status::Approved { .. }
    ));
    store.decide(&all[0].id, false, "bob").unwrap();
    assert!(store.active().unwrap().is_empty());
}
