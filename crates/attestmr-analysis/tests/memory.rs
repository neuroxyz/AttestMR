//! Incident retrieval finds the postmortem about the function a change touches.
#![allow(clippy::unwrap_used, clippy::expect_used)] // Panicking is how a test fails.

use std::process::Command;

use attestmr_analysis::memory::{index_repo, Memory, MemoryKind};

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

#[test]
fn planted_postmortem_is_found_for_the_same_function() {
    let repo = tempfile::tempdir().unwrap();
    let r = repo.path();
    git(r, &["init", "-q", "-b", "main"]);
    std::fs::create_dir_all(r.join("docs/postmortems")).unwrap();
    std::fs::create_dir_all(r.join("src/payments")).unwrap();
    std::fs::write(
        r.join("docs/postmortems/INC-142-double-charge.md"),
        "# INC-142: customers charged twice\n\nA retry in `charge_card` in src/payments/charge.py re-sent the request after a timeout without an idempotency key.\n\n## Fix\nPass the order id as idempotency key.\n",
    )
    .unwrap();
    std::fs::write(
        r.join("docs/postmortems/INC-99-login.md"),
        "# INC-99: login outage\n\nSession cookies expired early in `refresh_session`.\n",
    )
    .unwrap();
    std::fs::write(
        r.join("src/payments/charge.py"),
        "def charge_card(order):\n    return gateway.post(order)\n",
    )
    .unwrap();
    git(r, &["add", "-A"]);
    git(r, &["commit", "-qm", "init"]);
    std::fs::write(
        r.join("src/payments/charge.py"),
        "def charge_card(order):\n    return gateway.post(order, key=order.id)\n",
    )
    .unwrap();
    git(
        r,
        &[
            "commit",
            "-qam",
            "fix: send idempotency key from charge_card (INC-142)",
        ],
    );

    let data = tempfile::tempdir().unwrap();
    let (memory, n) = index_repo(
        data.path(),
        r,
        "HEAD",
        &["docs/postmortems".to_owned()],
        100,
        None,
    )
    .unwrap();
    assert_eq!(n, 3, "two postmortems and one bug-fix commit");
    let notes = memory
        .notes(
            &["charge_card".to_owned()],
            &["src/payments/charge.py".to_owned()],
            5,
        )
        .unwrap();
    assert_eq!(notes[0].id, "INC-142", "{notes:#?}");
    assert_eq!(notes[0].kind, MemoryKind::Postmortem);
    assert_eq!(
        notes[0].related.len(),
        1,
        "the fix commit citing INC-142 is folded into it"
    );
    assert!(
        !notes.iter().any(|n| n.kind == MemoryKind::BugFix),
        "{notes:#?}"
    );
    assert!(
        !notes.iter().take(2).any(|n| n.id == "INC-99"),
        "unrelated incident ranks below: {notes:#?}"
    );
    // The index persists and reopens.
    let again = Memory::open(&Memory::dir(data.path(), r)).unwrap();
    assert_eq!(
        again.notes(&["charge_card".to_owned()], &[], 1).unwrap()[0].id,
        "INC-142"
    );
}
