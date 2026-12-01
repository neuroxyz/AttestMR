//! Risk score on a fixture repository with a known call graph.
#![allow(clippy::unwrap_used, clippy::expect_used)] // Panicking is how a test fails.

use std::process::Command;

use attestmr_analysis::diff::{changed_files, changed_lines};
use attestmr_analysis::risk::{score, GateCounts, RiskInput, SymbolGraph};

fn git(dir: &std::path::Path, args: &[&str]) {
    assert!(Command::new("git")
        .current_dir(dir)
        .args([
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@e",
            "-c",
            "core.hooksPath=/dev/null"
        ])
        .args(args)
        .status()
        .unwrap()
        .success());
}

fn write(root: &std::path::Path, rel: &str, content: &str) {
    let p = root.join(rel);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, content).unwrap();
}

#[test]
fn call_graph_sensitive_paths_and_owners() {
    let repo = tempfile::tempdir().unwrap();
    let r = repo.path();
    git(r, &["init", "-q", "-b", "main"]);
    // charge <- checkout <- api_pay ; charge <- refund
    write(
        r,
        "src/payments/core.py",
        "def charge(amount):\n    return amount\n",
    );
    write(r, "src/shop/checkout.py", "from src.payments.core import charge\n\ndef checkout(cart):\n    return charge(cart.total)\n");
    write(
        r,
        "src/shop/refund.py",
        "def refund(order):\n    return charge(-order.total)\n",
    );
    write(
        r,
        "src/api.py",
        "@app.post(\"/pay\")\ndef api_pay(req):\n    return checkout(req.cart)\n",
    );
    write(r, "src/util.py", "def unrelated():\n    return 1\n");
    write(
        r,
        ".github/CODEOWNERS",
        "* @team\n/src/payments/ @payments-leads\n",
    );
    git(r, &["add", "-A"]);
    git(r, &["commit", "-qm", "init"]);
    write(
        r,
        "src/payments/core.py",
        "def charge(amount):\n    return amount\n\n",
    );
    git(r, &["commit", "-qam", "fix: rounding bug in charge"]);
    git(r, &["checkout", "-qb", "work"]);
    write(
        r,
        "src/payments/core.py",
        "import hmac\n\ndef charge(amount):\n    return round(amount, 2)\n",
    );
    write(
        r,
        "migrations/002_add_currency.sql",
        "ALTER TABLE payments ADD COLUMN currency TEXT;\n",
    );
    git(r, &["add", "-A"]);
    git(r, &["commit", "-qm", "feat: currency"]);

    let graph = SymbolGraph::build(r);
    assert_eq!(
        graph.reach("charge"),
        (2, 3),
        "checkout and refund call charge; api_pay calls checkout"
    );
    assert_eq!(graph.reach("unrelated"), (0, 0));

    let changed = changed_lines(r, "main", "work").unwrap();
    let files: Vec<String> = changed_files(r, "main", "work")
        .unwrap()
        .into_iter()
        .map(|(_, p)| p)
        .collect();
    let cache = tempfile::tempdir().unwrap();
    let report = score(&RiskInput {
        repo: r,
        head_dir: r,
        head: "work",
        changed: &changed,
        changed_files: &files,
        sensitive_globs: &["**/payments/**".to_owned()],
        gates: GateCounts {
            cheating_findings: 0,
            security_findings: 1,
        },
        cache_dir: Some(cache.path()),
    });
    assert_eq!(report.changed_symbols, vec!["charge"]);
    let factor = |n: &str| report.factors.iter().find(|f| f.name == n).unwrap().clone();
    assert!(
        factor("blast_radius")
            .detail
            .contains("2 direct and 3 transitive"),
        "{:?}",
        factor("blast_radius")
    );
    let sensitive = factor("sensitive_paths");
    assert!(
        sensitive
            .detail
            .contains("src/payments/core.py (matches [paths] sensitive)")
            && sensitive
                .detail
                .contains("migrations/002_add_currency.sql (database migration"),
        "{sensitive:?}"
    );
    assert!(
        factor("history").detail.contains("1 of 4 past commits"),
        "{:?}",
        factor("history")
    );
    assert!(factor("change_shape").detail.contains("schema change"));
    assert_eq!(factor("gate_findings").points, 3);
    assert_eq!(report.owners, vec!["@payments-leads", "@team"]);
    assert_eq!(
        report.score,
        report
            .factors
            .iter()
            .map(|f| f.points)
            .sum::<u32>()
            .min(100)
    );
    assert!(report.score >= 30, "{report:#?}");
    // The graph for this commit is cached.
    assert_eq!(std::fs::read_dir(cache.path()).unwrap().count(), 1);
}
