//! Characters that change what a person sees without being visible:
//! zero-width characters, direction overrides (as in "Trojan Source"), and
//! Unicode tag characters, which can encode hidden ASCII text.

use serde::Serialize;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum InvisibleKind {
    ZeroWidth,
    Bidi,
    /// Unicode tag characters, which can encode hidden ASCII text.
    Tag,
    VariationSelector,
    Filler,
    SoftHyphen,
}

pub fn classify(c: char) -> Option<InvisibleKind> {
    use InvisibleKind::*;
    match c {
        '\u{200B}'
        | '\u{200C}'
        | '\u{200D}'
        | '\u{2060}'..='\u{2064}'
        | '\u{FEFF}'
        | '\u{180E}'
        | '\u{034F}' => Some(ZeroWidth),
        '\u{200E}'
        | '\u{200F}'
        | '\u{061C}'
        | '\u{202A}'..='\u{202E}'
        | '\u{2066}'..='\u{2069}' => Some(Bidi),
        '\u{E0000}'..='\u{E007F}' => Some(Tag),
        // FE0E/FE0F select text or emoji presentation and are common in normal text.
        '\u{FE00}'..='\u{FE0D}' | '\u{E0100}'..='\u{E01EF}' => Some(VariationSelector),
        '\u{115F}' | '\u{1160}' | '\u{3164}' | '\u{FFA0}' | '\u{FFF9}'..='\u{FFFB}' => Some(Filler),
        '\u{00AD}' => Some(SoftHyphen),
        _ => None,
    }
}

pub fn is_bengali(c: char) -> bool {
    ('\u{0980}'..='\u{09FF}').contains(&c)
}

pub fn is_pictographic(c: char) -> bool {
    // Approximation of Extended_Pictographic, enough for emoji ZWJ sequences.
    matches!(c, '\u{1F000}'..='\u{1FAFF}' | '\u{2600}'..='\u{27BF}')
}
