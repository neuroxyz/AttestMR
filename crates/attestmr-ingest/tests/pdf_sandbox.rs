//! PDF conversion with pdftotext inside the sandbox. Builds a small poppler
//! image, so it needs a container runtime and network: ATTESTMR_TEST_NETWORK=1.
#![allow(clippy::unwrap_used, clippy::expect_used)] // Panicking is how a test fails.

use std::io::Write;
use std::process::{Command, Stdio};

use attestmr_core::config::{ContainerRuntime, IngestConfig, SandboxConfig};
use attestmr_ingest::{parse_document, ParseOptions};
use attestmr_sandbox::runtime::detect;
use attestmr_sandbox::ContainerSandbox;

const IMAGE: &str = "attestmr-test-poppler:latest";

fn pdf(text: &str) -> Vec<u8> {
    let content = format!("BT /F1 12 Tf 72 720 Td ({text}) Tj ET");
    let objects = [
        "<< /Type /Catalog /Pages 2 0 R >>".to_owned(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_owned(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> >> >>".to_owned(),
        format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len()),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_owned(),
    ];
    let mut out = b"%PDF-1.4\n".to_vec();
    let mut offsets = Vec::new();
    for (i, obj) in objects.iter().enumerate() {
        offsets.push(out.len());
        out.extend(format!("{} 0 obj\n{obj}\nendobj\n", i + 1).as_bytes());
    }
    let xref = out.len();
    out.extend(b"xref\n0 6\n0000000000 65535 f \n");
    for o in offsets {
        out.extend(format!("{o:010} 00000 n \n").as_bytes());
    }
    out.extend(
        format!("trailer\n<< /Size 6 /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n").as_bytes(),
    );
    out
}

#[tokio::test]
async fn pdftotext_runs_in_the_sandbox() {
    if std::env::var("ATTESTMR_TEST_NETWORK").ok().as_deref() != Some("1") {
        eprintln!("skipping: set ATTESTMR_TEST_NETWORK=1 to run");
        return;
    }
    let rt = detect(ContainerRuntime::Auto).await.unwrap();
    let mut build = Command::new(&rt.binary)
        .args(["build", "-q", "-t", IMAGE, "-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    build
        .stdin
        .take()
        .unwrap()
        .write_all(b"FROM alpine:3.21\nRUN apk add --no-cache poppler-utils\n")
        .unwrap();
    assert!(build.wait().unwrap().success());

    let sandbox = ContainerSandbox::new(rt);
    let sandbox_config = SandboxConfig::default();
    let ingest = IngestConfig {
        pdf_image: Some(IMAGE.into()),
        ..IngestConfig::default()
    };
    let opts = ParseOptions {
        sandbox: Some(&sandbox),
        sandbox_config: &sandbox_config,
        ingest: &ingest,
    };
    let doc = parse_document(
        "refunds.pdf",
        &pdf("Refunds are issued within 14 days."),
        &opts,
    )
    .await
    .unwrap();
    assert_eq!(doc.blocks[0].text, "Refunds are issued within 14 days.");
    assert!(
        doc.notes.is_empty(),
        "sandboxed pdftotext should be used, not the fallback: {:?}",
        doc.notes
    );
}
