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

/// Scripts whose spelling uses ZWNJ and ZWJ between letters: Arabic and
/// Persian, Syriac, the Indic scripts, Sinhala, Myanmar and Khmer.
pub fn uses_joiners(c: char) -> bool {
    matches!(c,
        '\u{0600}'..='\u{06FF}'
        | '\u{0700}'..='\u{074F}'
        | '\u{0750}'..='\u{077F}'
        | '\u{08A0}'..='\u{08FF}'
        | '\u{0900}'..='\u{0DFF}'
        | '\u{1000}'..='\u{109F}'
        | '\u{1780}'..='\u{17FF}'
        | '\u{A8E0}'..='\u{A8FF}'
        | '\u{FB50}'..='\u{FDFF}'
        | '\u{FE70}'..='\u{FEFF}')
}

/// Whether a ZWNJ or ZWJ between `prev` and `next` is part of the text: in a
/// word of a script that uses joiners, or (ZWJ) inside an emoji sequence.
pub fn joiner_in_context(c: char, prev: Option<char>, next: Option<char>) -> bool {
    match c {
        '\u{200C}' | '\u{200D}' => {
            let script = prev.is_some_and(uses_joiners) && next.is_some_and(uses_joiners);
            let emoji = c == '\u{200D}'
                && prev.is_some_and(is_pictographic)
                && next.is_some_and(is_pictographic);
            script || emoji
        }
        _ => false,
    }
}

pub fn is_pictographic(c: char) -> bool {
    // Approximation of Extended_Pictographic, enough for emoji ZWJ sequences.
    matches!(c, '\u{1F000}'..='\u{1FAFF}' | '\u{2600}'..='\u{27BF}')
}
