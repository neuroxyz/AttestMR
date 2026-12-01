#[derive(Debug, thiserror::Error)]
pub enum IngestError {
    #[error("unsupported document type {0:?}; use .md, .txt, .pdf, .docx or .html")]
    Unsupported(String),
    #[error("{0} is larger than the configured limit")]
    TooLarge(String),
    #[error("cannot read document: {0}")]
    Malformed(String),
    #[error("requirement extraction failed: {0}")]
    Extraction(String),
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
}
