//! Document parsing and requirement extraction.
//!
//! Everything read here is untrusted data. Parsing preserves structure and
//! provenance; flagging marks text that tries to instruct the tool so a human
//! sees it, and nothing here ever acts on document content.

pub mod answer;
pub mod contract;
pub mod document;
pub mod error;
pub mod extract;
pub mod flags;
pub mod lang;
mod parse;
pub mod steps;

use attestmr_core::config::{IngestConfig, SandboxConfig};
use attestmr_sandbox::Sandbox;
use sha2::{Digest, Sha256};
use unicode_normalization::UnicodeNormalization;

pub use document::{Block, BlockKind, Document, Format, Hidden};
pub use error::IngestError;
pub use extract::{extract_requirements, is_bilingual, ExtractOptions, Extraction, LangOption};
pub use flags::{FlagKind, InjectionFlag};
pub use lang::Lang;
pub use steps::{
    apply_command, approve_spec, store_inputs, IngestServices, IngestStep, Origin, SpecApprovalStep,
};

pub struct ParseOptions<'a> {
    /// Used for PDF conversion when `ingest.pdf_image` is set.
    pub sandbox: Option<&'a dyn Sandbox>,
    pub sandbox_config: &'a SandboxConfig,
    pub ingest: &'a IngestConfig,
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

/// Parses one document. `name` is used in source references and to pick the
/// format by extension.
pub async fn parse_document(
    name: &str,
    bytes: &[u8],
    opts: &ParseOptions<'_>,
) -> Result<Document, IngestError> {
    if bytes.len() as u64 > opts.ingest.max_document_mb.saturating_mul(1024 * 1024) {
        return Err(IngestError::TooLarge(name.to_owned()));
    }
    let ext = std::path::Path::new(name)
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("");
    let format =
        Format::from_extension(ext).ok_or_else(|| IngestError::Unsupported(ext.to_owned()))?;
    let mut notes = Vec::new();
    let raw = match format {
        Format::Markdown => parse::markdown::parse(&decode_text(bytes, &mut notes)),
        Format::Text => parse::text::parse(&decode_text(bytes, &mut notes)),
        Format::Html => parse::html::parse(&decode_text(bytes, &mut notes)),
        Format::Docx => parse::docx::parse(bytes)?,
        Format::Pdf => {
            let pdf = parse::pdf::parse(
                bytes,
                opts.sandbox,
                opts.ingest.pdf_image.as_deref(),
                opts.sandbox_config,
            )
            .await?;
            notes.extend(pdf.note);
            pdf.blocks
        }
    };
    Ok(finish(name, sha256_hex(bytes), format, raw, notes))
}

fn decode_text(bytes: &[u8], notes: &mut Vec<String>) -> String {
    let bytes = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(bytes);
    match std::str::from_utf8(bytes) {
        Ok(s) => s.to_owned(),
        Err(_) => {
            notes.push("document is not valid UTF-8; undecodable bytes were replaced".into());
            String::from_utf8_lossy(bytes).into_owned()
        }
    }
}

/// Normalisation, heading paths, language detection and flagging, identical for every format.
fn finish(
    name: &str,
    sha256: String,
    format: Format,
    raw: Vec<document::RawBlock>,
    notes: Vec<String>,
) -> Document {
    let mut headings: Vec<(u8, String)> = Vec::new();
    let mut blocks = Vec::new();
    for rb in raw {
        // NFC so visually identical text compares equal; Bangla in particular has
        // several encodings of the same conjunct.
        let nfc: String = rb.text.nfc().collect();
        let (text, report) = attestmr_llm::strip_invisible(&nfc);
        let text = text.trim().to_owned();
        if text.is_empty() {
            continue;
        }
        if let BlockKind::Heading { level } = rb.kind {
            if rb.hidden.is_none() {
                headings.retain(|(l, _)| *l < level);
            }
        }
        let path: Vec<String> = headings.iter().map(|(_, h)| h.clone()).collect();
        let block = Block {
            index: blocks.len(),
            lang: lang::detect(&text),
            kind: rb.kind.clone(),
            text,
            headings: path,
            hidden: rb.hidden,
            invisible_removed: report.total(),
        };
        if let BlockKind::Heading { level } = rb.kind {
            // Hidden headings must not rename the visible sections around them.
            if rb.hidden.is_none() {
                headings.push((level, block.text.clone()));
            }
        }
        blocks.push(block);
    }
    let lang = lang::dominant(
        blocks
            .iter()
            .filter(|b| b.hidden.is_none())
            .map(|b| (&b.lang, b.text.len())),
    );
    let flags = blocks
        .iter()
        .flat_map(|b| flags::scan_block(name, b))
        .collect();
    Document {
        name: name.to_owned(),
        sha256,
        format,
        blocks,
        lang,
        flags,
        notes,
    }
}
