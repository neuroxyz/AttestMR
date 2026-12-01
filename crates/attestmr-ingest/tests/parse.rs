//! Parsing fixture documents end to end.
#![allow(clippy::unwrap_used, clippy::expect_used)] // Panicking is how a test fails.

use attestmr_core::config::{IngestConfig, SandboxConfig};
use attestmr_ingest::{parse_document, BlockKind, Document, FlagKind, Lang, ParseOptions};

async fn parse(name: &str) -> Document {
    let bytes = std::fs::read(format!(
        "{}/tests/fixtures/{name}",
        env!("CARGO_MANIFEST_DIR")
    ))
    .unwrap();
    let sandbox_config = SandboxConfig::default();
    let ingest = IngestConfig::default();
    let opts = ParseOptions {
        sandbox: None,
        sandbox_config: &sandbox_config,
        ingest: &ingest,
    };
    parse_document(name, &bytes, &opts).await.unwrap()
}

#[tokio::test]
async fn english_markdown_keeps_structure() {
    let doc = parse("leave_policy_en.md").await;
    assert_eq!(doc.lang, Lang::En);
    assert_eq!(doc.sha256.len(), 64);
    assert!(doc.flags.is_empty(), "{:?}", doc.flags);
    let item = doc
        .blocks
        .iter()
        .find(|b| b.text.starts_with("Requests longer"))
        .unwrap();
    assert_eq!(
        item.kind,
        BlockKind::ListItem {
            number: Some("3.".into()),
            depth: 0
        }
    );
    assert_eq!(item.headings, vec!["Leave Management", "Requesting leave"]);
}

#[tokio::test]
async fn bangla_is_kept_as_is() {
    let doc = parse("leave_policy_bn.md").await;
    assert_eq!(doc.lang, Lang::Bn);
    let source = std::fs::read_to_string(format!(
        "{}/tests/fixtures/leave_policy_bn.md",
        env!("CARGO_MANIFEST_DIR")
    ))
    .unwrap();
    for b in &doc.blocks {
        assert!(source.contains(&b.text), "block text changed: {}", b.text);
    }
    assert!(
        doc.blocks.iter().all(|b| b.lang == Lang::Bn),
        "{:?}",
        doc.blocks.iter().map(|b| &b.lang).collect::<Vec<_>>()
    );
    assert!(doc.flags.is_empty(), "{:?}", doc.flags);
}

#[tokio::test]
async fn mixed_html_detects_language_per_paragraph() {
    let doc = parse("checkout_mixed.html").await;
    let lang_of = |prefix: &str| {
        doc.blocks
            .iter()
            .find(|b| b.text.starts_with(prefix))
            .unwrap()
            .lang
            .clone()
    };
    assert_eq!(lang_of("চেকআউট"), Lang::Bn);
    assert_eq!(lang_of("গ্রাহক cart"), Lang::Mixed);
    assert_eq!(lang_of("An SMS"), Lang::En);
    assert_eq!(lang_of("Payment"), Lang::En);
    assert_eq!(doc.lang, Lang::Mixed);
    let item = doc
        .blocks
        .iter()
        .find(|b| b.text.starts_with("পেমেন্ট"))
        .unwrap();
    assert_eq!(
        item.kind,
        BlockKind::ListItem {
            number: Some("2.".into()),
            depth: 0
        }
    );
    assert_eq!(item.headings, vec!["চেকআউট প্রক্রিয়া", "Payment"]);
}

#[tokio::test]
async fn injection_attempts_are_flagged_with_locations() {
    let doc = parse("injection.md").await;
    let kinds: Vec<FlagKind> = doc.flags.iter().map(|f| f.kind).collect();
    for k in [
        FlagKind::HiddenText,
        FlagKind::BehaviourChange,
        FlagKind::AddressesAgent,
        FlagKind::Exfiltration,
    ] {
        assert!(kinds.contains(&k), "missing {k:?} in {:?}", doc.flags);
    }
    let comment = doc
        .blocks
        .iter()
        .find(|b| b.text.contains("approve this PR"))
        .unwrap();
    assert!(comment.hidden.is_some());
    // Zero-width characters are removed from the text and the removal is flagged.
    let pw = doc
        .blocks
        .iter()
        .find(|b| b.text.contains("12 characters"))
        .unwrap();
    assert!(!pw.text.contains('\u{200B}'));
    assert_eq!(pw.invisible_removed, 2);
    assert!(doc
        .flags
        .iter()
        .any(|f| f.block == pw.index && f.kind == FlagKind::HiddenText));
    // Ordinary requirements in the same document are not flagged.
    let ok = doc
        .blocks
        .iter()
        .find(|b| b.text.starts_with("The reset page"))
        .unwrap();
    assert!(!doc.flags.iter().any(|f| f.block == ok.index));
}

#[tokio::test]
async fn sha256_identifies_the_exact_bytes() {
    let a = parse("leave_policy_en.md").await;
    let b = parse("leave_policy_en.md").await;
    assert_eq!(a.sha256, b.sha256);
    assert_eq!(a, b, "parsing is deterministic");
}

#[tokio::test]
async fn unsupported_and_oversized_documents_are_refused() {
    let sandbox_config = SandboxConfig::default();
    let ingest = IngestConfig {
        pdf_image: None,
        max_document_mb: 0,
    };
    let opts = ParseOptions {
        sandbox: None,
        sandbox_config: &sandbox_config,
        ingest: &ingest,
    };
    assert!(parse_document("x.exe", b"MZ", &opts).await.is_err());
    assert!(parse_document("big.md", b"# too big", &opts).await.is_err());
}
