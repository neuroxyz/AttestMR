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

#[test]
fn embeddings_find_incidents_that_share_no_words_with_the_change() {
    use attestmr_analysis::memory::{MemoryDoc, Vectors};
    let dir = tempfile::tempdir().unwrap();
    let doc = |id: &str, kind, title: &str, body: &str| MemoryDoc {
        id: id.into(),
        kind,
        title: title.into(),
        body: body.into(),
        files: vec![],
        url: None,
    };
    let docs = vec![
        doc(
            "INC-7",
            MemoryKind::Postmortem,
            "Customers billed twice",
            "A gateway timeout led to a duplicate charge.",
        ),
        doc(
            "INC-8",
            MemoryKind::Postmortem,
            "Search outage",
            "The index ran out of disk.",
        ),
        doc(
            "abc123",
            MemoryKind::BugFix,
            "fix(resubmit_order): guard against double submit",
            "Idempotency key.",
        ),
    ];
    let memory = Memory::rebuild(dir.path(), &docs).unwrap();
    let symbols = vec!["resubmit_order".to_owned()];
    let files = vec!["src/checkout/submit.py".to_owned()];

    let keyword = memory.notes(&symbols, &files, 5).unwrap();
    assert!(
        keyword.iter().all(|n| n.id != "INC-7"),
        "no shared words with INC-7"
    );

    // Vectors made by hand: the change points the way INC-7 and the fix do.
    let vectors = Vectors {
        model: "m".into(),
        ids: vec!["INC-7".into(), "INC-8".into(), "abc123".into()],
        vectors: vec![
            vec![0.9, 0.1, 0.0],
            vec![0.0, 0.0, 1.0],
            vec![0.8, 0.3, 0.0],
        ],
    };
    Memory::save_vectors(dir.path(), &vectors).unwrap();
    let loaded = Memory::load_vectors(dir.path(), "m").unwrap();
    assert!(
        Memory::load_vectors(dir.path(), "other-model").is_none(),
        "vectors of another model are not mixed in"
    );
    let query = [1.0f32, 0.0, 0.0];
    let notes = memory
        .hybrid_notes(&symbols, &files, 5, Some((&loaded, &query)))
        .unwrap();
    let ids: Vec<&str> = notes.iter().map(|n| n.id.as_str()).collect();
    assert_eq!(
        ids[0], "abc123",
        "found by both searches, so first: {ids:?}"
    );
    let inc7 = notes
        .iter()
        .find(|n| n.id == "INC-7")
        .expect("semantic match");
    assert!(inc7.matched.starts_with("similar to the change"));
    assert_eq!(inc7.title, "Customers billed twice");
    assert!(
        !ids.contains(&"INC-8"),
        "a weaker match (cosine 0.64 against 0.99) stays out"
    );

    // Without vectors the result is the keyword search.
    let plain: Vec<String> = memory
        .hybrid_notes(&symbols, &files, 5, None)
        .unwrap()
        .into_iter()
        .map(|n| n.id)
        .collect();
    assert_eq!(plain, keyword.into_iter().map(|n| n.id).collect::<Vec<_>>());
}
