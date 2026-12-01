//! Format parsers. Each turns bytes into raw blocks in reading order;
//! normalisation, language detection and flagging happen afterwards, the same
//! way for every format.

pub(crate) mod docx;
pub(crate) mod html;
pub(crate) mod markdown;
pub(crate) mod pdf;
pub(crate) mod text;

/// Collapses runs of spaces and tabs, trims, and drops empty lines at the ends.
pub(crate) fn tidy(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for (i, line) in text.lines().enumerate() {
        if i > 0 {
            out.push('\n');
        }
        let mut last_space = false;
        for c in line.trim().chars() {
            if c == ' ' || c == '\t' || c == '\u{00A0}' {
                if !last_space {
                    out.push(' ');
                }
                last_space = true;
            } else {
                out.push(c);
                last_space = false;
            }
        }
    }
    out.trim().to_owned()
}
