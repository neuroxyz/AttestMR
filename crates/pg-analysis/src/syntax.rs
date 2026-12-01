//! Tree-sitter setup shared by the analyses.

use std::path::Path;

use serde::{Deserialize, Serialize};
use tree_sitter::{Language, Parser, Tree};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SourceLanguage {
    Python,
    TypeScript,
    Tsx,
    JavaScript,
    Rust,
}

impl SourceLanguage {
    pub fn grammar(self) -> Language {
        match self {
            SourceLanguage::Python => tree_sitter_python::LANGUAGE.into(),
            // The TypeScript grammar parses plain JavaScript well enough for interfaces.
            SourceLanguage::TypeScript | SourceLanguage::JavaScript => {
                tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into()
            }
            SourceLanguage::Tsx => tree_sitter_typescript::LANGUAGE_TSX.into(),
            SourceLanguage::Rust => tree_sitter_rust::LANGUAGE.into(),
        }
    }
}

pub fn language_for_path(path: &Path) -> Option<SourceLanguage> {
    match path.extension()?.to_str()? {
        "py" => Some(SourceLanguage::Python),
        "ts" | "mts" | "cts" => Some(SourceLanguage::TypeScript),
        "tsx" => Some(SourceLanguage::Tsx),
        "js" | "mjs" | "cjs" | "jsx" => Some(SourceLanguage::JavaScript),
        "rs" => Some(SourceLanguage::Rust),
        _ => None,
    }
}

#[derive(Debug, thiserror::Error)]
pub enum SyntaxError {
    #[error("tree-sitter grammar for {0:?} could not be loaded")]
    Grammar(SourceLanguage),
    #[error("could not parse source")]
    Parse,
}

pub fn parse(language: SourceLanguage, source: &str) -> Result<Tree, SyntaxError> {
    let mut parser = Parser::new();
    parser
        .set_language(&language.grammar())
        .map_err(|_| SyntaxError::Grammar(language))?;
    parser.parse(source, None).ok_or(SyntaxError::Parse)
}
