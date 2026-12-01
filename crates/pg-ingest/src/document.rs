//! The parsed form of a business document: an ordered list of blocks that
//! remembers headings, list numbering and where each paragraph came from.

use serde::{Deserialize, Serialize};

use crate::flags::InjectionFlag;
use crate::lang::Lang;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Format {
    Markdown,
    Text,
    Html,
    Docx,
    Pdf,
}

impl Format {
    pub fn from_extension(ext: &str) -> Option<Self> {
        match ext.to_ascii_lowercase().as_str() {
            "md" | "markdown" => Some(Format::Markdown),
            "txt" | "text" => Some(Format::Text),
            "html" | "htm" => Some(Format::Html),
            "docx" => Some(Format::Docx),
            "pdf" => Some(Format::Pdf),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "type")]
pub enum BlockKind {
    Heading {
        level: u8,
    },
    Paragraph,
    /// `number` is the visible label ("3.", "b)"), absent for bullets.
    ListItem {
        number: Option<String>,
        depth: u8,
    },
    Code,
    TableCell,
}

/// Why a block is not visible to a person reading the document normally.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Hidden {
    /// Word "hidden" formatting, `display:none`, `hidden` attribute and similar.
    Styled,
    /// White or near-invisible text, or a tiny font.
    Camouflaged,
    /// HTML or Markdown comments.
    Comment,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Block {
    /// Position in the document, counting every block. Stable for the same input.
    pub index: usize,
    pub kind: BlockKind,
    pub text: String,
    /// Enclosing headings, outermost first.
    pub headings: Vec<String>,
    pub lang: Lang,
    pub hidden: Option<Hidden>,
    /// Invisible characters removed from this block during normalisation.
    pub invisible_removed: usize,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Document {
    /// File name as given by the user; used in source references.
    pub name: String,
    pub sha256: String,
    pub format: Format,
    pub blocks: Vec<Block>,
    pub lang: Lang,
    pub flags: Vec<InjectionFlag>,
    /// Non-fatal problems, e.g. "PDF converted with the fallback extractor".
    pub notes: Vec<String>,
}

/// A block as produced by a format parser, before normalisation.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct RawBlock {
    pub kind: BlockKind,
    pub text: String,
    pub hidden: Option<Hidden>,
}

impl RawBlock {
    pub fn new(kind: BlockKind, text: impl Into<String>) -> Self {
        Self {
            kind,
            text: text.into(),
            hidden: None,
        }
    }

    pub fn hidden(mut self, why: Option<Hidden>) -> Self {
        self.hidden = why;
        self
    }
}
