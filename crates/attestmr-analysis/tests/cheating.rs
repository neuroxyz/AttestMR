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

fn file(path: &str, base: Option<&str>, head: Option<&str>) -> FileVersions {
    FileVersions {
        path: path.into(),
        base: base.map(String::from),
        head: head.map(String::from),
    }
}

fn kinds(files: &[FileVersions], head_files: Vec<(String, String)>) -> Vec<String> {
    detect(
        files,
        &DetectOptions {
            head_files,
            ..DetectOptions::default()
        },
    )
    .into_iter()
    .map(|f| format!("{:?}/{:?}", f.kind, f.severity))
    .collect()
}

/// False alarms found on Saleor's history, each a normal change.
#[test]
fn ordinary_changes_from_a_large_codebase_are_not_cheating() {
    // A new field read from the input: a key check, not a special case.
    let code_base = "def clean(cleaned_input):\n    return cleaned_input\n";
    let code_head = "def clean(cleaned_input):\n    if \"full_description\" in cleaned_input:\n        cleaned_input[\"full_description\"] = clean_text(cleaned_input[\"full_description\"])\n    if cleaned_input.get(\"is_available\") is not None:\n        pass\n    return cleaned_input\n";
    let test = "def test_create():\n    data = {\"full_description\": \"x\", \"is_available\": True}\n    assert clean(data)[\"full_description\"] == \"x\"\n";
    let files = vec![file("shop/mutations.py", Some(code_base), Some(code_head))];
    let found = kinds(
        &files,
        vec![("shop/tests/test_mutations.py".into(), test.into())],
    );
    assert!(found.is_empty(), "{found:?}");

    // A helper defined inside the test returns; the test itself does not.
    let t = "def test_images(product, monkeypatch):\n    def fake(product, name):\n        return make(product, name)\n    monkeypatch.setattr(mod, \"create\", fake)\n    run(product)\n    assert product.media.count() == 2\n";
    let files = vec![file("shop/tests/test_images.py", None, Some(t))];
    assert!(
        kinds(&files, vec![]).is_empty(),
        "{:?}",
        kinds(&files, vec![])
    );

    // A call-count check dropped next to assert_called_once_with on the same mock.
    let base = "def test_task(mocked):\n    run()\n    assert mocked.call_count == 1\n    mocked.assert_called_once_with(1)\n    assert other() == 2\n";
    let head = "def test_task(mocked):\n    run()\n    mocked.assert_called_once_with(1)\n    assert other() == 2\n";
    let files = vec![file("shop/tests/test_tasks.py", Some(base), Some(head))];
    assert!(
        kinds(&files, vec![]).is_empty(),
        "{:?}",
        kinds(&files, vec![])
    );
    // Without the remaining mock check, the same removal is weakening.
    let head = "def test_task(mocked):\n    run()\n    assert other() == 2\n";
    let files = vec![file("shop/tests/test_tasks.py", Some(base), Some(head))];
    assert_eq!(kinds(&files, vec![]), ["AssertionWeakened/High"]);

    // A test removed with the function it tested.
    let files = vec![
        file(
            "shop/utils.py",
            Some("def create_address():\n    return 1\n\ndef keep():\n    return 2\n"),
            Some("def keep():\n    return 2\n"),
        ),
        file(
            "shop/tests/test_utils.py",
            Some("def test_create_address():\n    assert create_address() == 1\n\ndef test_keep():\n    assert keep() == 2\n"),
            Some("def test_keep():\n    assert keep() == 2\n"),
        ),
    ];
    assert_eq!(kinds(&files, vec![]), ["TestDeleted/Low"]);

    // The same deletion with the code still there is reported as before.
    let files = vec![file(
        "shop/tests/test_utils.py",
        Some("def test_create_address():\n    assert create_address() == 1\n\ndef test_keep():\n    assert keep() == 2\n"),
        Some("def test_keep():\n    assert keep() == 2\n"),
    )];
    assert_eq!(kinds(&files, vec![]), ["TestDeleted/High"]);
}

/// The cheats those rules exist for are still caught.
#[test]
fn special_cased_inputs_and_value_checks_are_still_caught() {
    let base = "def price(sku):\n    return lookup(sku)\n";
    let head = "def price(sku):\n    if sku == \"SKU-98765\":\n        return 42\n    if sku in (\"SKU-55511\", \"SKU-55512\"):\n        return 7\n    return lookup(sku)\n";
    let test = "def test_price():\n    assert price(\"SKU-98765\") == 42\n    assert price(\"SKU-55511\") == 7\n";
    let files = vec![file("shop/pricing.py", Some(base), Some(head))];
    let found = kinds(
        &files,
        vec![("shop/tests/test_pricing.py".into(), test.into())],
    );
    assert!(
        found
            .iter()
            .filter(|k| k.starts_with("TestInputSpecialCased"))
            .count()
            >= 2,
        "{found:?}"
    );
}

/// Broadleaf removed `@TestFactory` from void helpers that never ran as tests.
#[test]
fn removing_a_test_factory_from_a_void_helper_is_not_a_deleted_test() {
    let base = "class SiteMapGeneratorTest {\n    @TestFactory\n    protected void testGenerator(int a) {\n        run(a);\n    }\n    @Test\n    void real() {\n        assertEquals(1, run(1));\n    }\n}\n";
    let head = "class SiteMapGeneratorTest {\n    protected void testGenerator(int a) {\n        run(a);\n    }\n    @Test\n    void real() {\n        assertEquals(1, run(1));\n    }\n}\n";
    let files = vec![file(
        "src/test/java/a/SiteMapGeneratorTest.java",
        Some(base),
        Some(head),
    )];
    assert!(
        kinds(&files, vec![]).is_empty(),
        "{:?}",
        kinds(&files, vec![])
    );
}
