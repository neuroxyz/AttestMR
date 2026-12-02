//! PDF text extraction. `pdftotext` runs inside the sandbox when an image is
//! configured, because PDF parsers are a classic attack surface; otherwise a
//! pure-Rust extractor runs on a blocking thread so a panic can't take the
//! process down.

use std::time::Duration;

use attestmr_core::config::SandboxConfig;
use attestmr_sandbox::{Limits, Network, Sandbox, SandboxSpec};

use crate::document::RawBlock;
use crate::error::IngestError;

use super::text;

pub(crate) struct PdfText {
    pub blocks: Vec<RawBlock>,
    pub note: Option<String>,
}

pub(crate) async fn parse(
    bytes: &[u8],
    sandbox: Option<&dyn Sandbox>,
    image: Option<&str>,
    sandbox_config: &SandboxConfig,
) -> Result<PdfText, IngestError> {
    if let (Some(sandbox), Some(image)) = (sandbox, image) {
        match via_sandbox(bytes, sandbox, image, sandbox_config).await {
            Ok(text) => {
                return Ok(PdfText {
                    blocks: text::parse_pages(&text),
                    note: None,
                })
            }
            Err(e) => {
                tracing::warn!(error = %e, "pdftotext in sandbox failed; using built-in extractor")
            }
        }
    }
    let owned = bytes.to_vec();
    let text = tokio::task::spawn_blocking(move || pdf_extract::extract_text_from_mem(&owned))
        .await
        .map_err(|_| IngestError::Malformed("pdf: extractor crashed on this file".into()))?
        .map_err(|e| IngestError::Malformed(format!("pdf: {e}")))?;
    Ok(PdfText {
        blocks: text::parse_pages(&text),
        note: Some("PDF text extracted with the built-in extractor; layout may be less accurate than pdftotext".into()),
    })
}

async fn via_sandbox(
    bytes: &[u8],
    sandbox: &dyn Sandbox,
    image: &str,
    config: &SandboxConfig,
) -> Result<String, IngestError> {
    let dir = tempfile::tempdir()?;
    std::fs::write(dir.path().join("in.pdf"), bytes)?;
    let spec = SandboxSpec {
        image: image.to_owned(),
        command: ["pdftotext", "-enc", "UTF-8", "in.pdf", "out.txt"]
            .map(String::from)
            .to_vec(),
        workdir: dir.path().to_path_buf(),
        env: Default::default(),
        network: Network::Off,
        limits: Limits {
            cpus: 1.0,
            memory_mb: 512,
            pids: 64,
            timeout: Duration::from_secs(120),
            tmpfs_mb: 64,
        },
        output_limit: config.output_limit_bytes,
        mounts: Vec::new(),
        docker: None,
    };
    let out = sandbox
        .run(&spec)
        .await
        .map_err(|e| IngestError::Malformed(format!("pdftotext: {e}")))?;
    if !out.success() {
        return Err(IngestError::Malformed(format!(
            "pdftotext exited with {:?}: {}",
            out.exit_code,
            out.stderr.trim()
        )));
    }
    Ok(std::fs::read_to_string(dir.path().join("out.txt"))?)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A minimal one-page PDF with the given lines in Helvetica.
    pub(crate) fn pdf(lines: &[&str]) -> Vec<u8> {
        let mut content = String::from("BT /F1 12 Tf 72 720 Td 16 TL\n");
        for line in lines {
            let escaped = line
                .replace('\\', "\\\\")
                .replace('(', "\\(")
                .replace(')', "\\)");
            content.push_str(&format!("({escaped}) Tj T*\n"));
        }
        content.push_str("ET");
        let objects = [
            "<< /Type /Catalog /Pages 2 0 R >>".to_owned(),
            "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_owned(),
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> >> >>".to_owned(),
            format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len()),
            "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>".to_owned(),
        ];
        let mut out = b"%PDF-1.4\n".to_vec();
        let mut offsets = Vec::new();
        for (i, obj) in objects.iter().enumerate() {
            offsets.push(out.len());
            out.extend(format!("{} 0 obj\n{obj}\nendobj\n", i + 1).as_bytes());
        }
        let xref = out.len();
        out.extend(format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1).as_bytes());
        for o in offsets {
            out.extend(format!("{o:010} 00000 n \n").as_bytes());
        }
        out.extend(
            format!(
                "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n",
                objects.len() + 1
            )
            .as_bytes(),
        );
        out
    }

    #[tokio::test]
    async fn builtin_extractor_reads_text() {
        let bytes = pdf(&[
            "Refunds are issued within 14 days.",
            "",
            "Managers approve refunds over 100 USD.",
        ]);
        let out = parse(&bytes, None, None, &SandboxConfig::default())
            .await
            .unwrap();
        let all: String = out
            .blocks
            .iter()
            .map(|b| b.text.clone())
            .collect::<Vec<_>>()
            .join(" ");
        assert!(all.contains("Refunds are issued within 14 days."), "{all}");
        assert!(all.contains("Managers approve refunds"), "{all}");
        assert!(out.note.is_some());
    }

    #[tokio::test]
    async fn garbage_is_an_error_not_a_panic() {
        assert!(
            parse(b"%PDF-1.4 garbage", None, None, &SandboxConfig::default())
                .await
                .is_err()
        );
    }
}
