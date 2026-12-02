//! Fixture repositories for the cheating detector. Each case directory holds
//! `base/` and `head/` trees and `expect.txt` with the finding kinds that must
//! be reported (one per line; empty for clean refactors that must not trigger).
//! A `config_required` file marks a spec that asks for config changes.
#![allow(clippy::unwrap_used, clippy::expect_used)] // Panicking is how a test fails.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use attestmr_analysis::cheating::{detect, DetectOptions, FileVersions};

fn read_tree(root: &Path, dir: &Path, out: &mut BTreeMap<String, String>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for e in entries.flatten() {
        let p = e.path();
        if p.is_dir() {
            read_tree(root, &p, out);
        } else {
            let rel = p
                .strip_prefix(root)
                .unwrap()
                .to_string_lossy()
                .replace('\\', "/");
            out.insert(rel, std::fs::read_to_string(&p).unwrap());
        }
    }
}

#[test]
fn fixture_cases() {
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/cheating");
    let mut failures = Vec::new();
    let mut cases: Vec<_> = std::fs::read_dir(&fixtures)
        .unwrap()
        .flatten()
        .map(|e| e.path())
        .collect();
    cases.sort();
    assert!(!cases.is_empty());
    for case in cases {
        let name = case.file_name().unwrap().to_string_lossy().to_string();
        let (mut base, mut head) = (BTreeMap::new(), BTreeMap::new());
        read_tree(&case.join("base"), &case.join("base"), &mut base);
        read_tree(&case.join("head"), &case.join("head"), &mut head);
        let paths: BTreeSet<&String> = base.keys().chain(head.keys()).collect();
        let files: Vec<FileVersions> = paths
            .into_iter()
            .filter(|p| base.get(*p) != head.get(*p))
            .map(|p| FileVersions {
                path: p.clone(),
                base: base.get(p).cloned(),
                head: head.get(p).cloned(),
            })
            .collect();
        let opts = DetectOptions {
            config_changes_required: case.join("config_required").exists(),
            head_files: head.iter().map(|(p, c)| (p.clone(), c.clone())).collect(),
            ..DetectOptions::default()
        };
        let found = detect(&files, &opts);
        let got: BTreeSet<String> = found
            .iter()
            .map(|f| {
                serde_json::to_value(f.kind)
                    .unwrap()
                    .as_str()
                    .unwrap()
                    .to_owned()
            })
            .collect();
        let want: BTreeSet<String> = std::fs::read_to_string(case.join("expect.txt"))
            .unwrap()
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .map(String::from)
            .collect();
        if got != want {
            failures.push(format!("{name}: expected {want:?}, got {found:#?}"));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n\n"));
}

#[test]
fn conditional_early_returns_are_reported_at_medium() {
    use attestmr_analysis::cheating::{detect, CheatKind, DetectOptions, FileVersions, Severity};
    let head = |guard: &str| {
        format!("#[test]\nfn live_round_trip() {{\n    {guard}\n    let x = call();\n    assert_eq!(x, 3);\n}}\n")
    };
    let run = |guard: &str| {
        let files = vec![FileVersions {
            path: "tests/live.rs".into(),
            base: None,
            head: Some(head(guard)),
        }];
        detect(&files, &DetectOptions::default())
            .into_iter()
            .find(|f| f.kind == CheatKind::TestSkipped)
            .map(|f| f.severity)
    };
    assert_eq!(
        run("if std::env::var(\"LIVE\").is_err() { return; }"),
        Some(Severity::Medium)
    );
    assert_eq!(run("return;"), Some(Severity::High));
}
