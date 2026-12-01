//! Per-paragraph language detection for English and Bangla.
//!
//! Script counting decides Bangla vs Latin reliably even for short lines;
//! whatlang is only consulted to tell English from other Latin-script text.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Lang {
    En,
    Bn,
    /// Substantial amounts of both scripts in one paragraph.
    Mixed,
    /// Another language, by ISO 639-3 code.
    Other(String),
    /// No letters, or too little text to tell.
    Unknown,
}

fn is_bengali(c: char) -> bool {
    ('\u{0980}'..='\u{09FF}').contains(&c)
}

pub fn detect(text: &str) -> Lang {
    let (mut bengali, mut latin, mut other) = (0usize, 0usize, 0usize);
    for c in text.chars() {
        if is_bengali(c) {
            // Bengali vowel signs and virama are not "alphabetic" in every sense; count them all.
            bengali += 1;
        } else if c.is_ascii_alphabetic() || ('\u{00C0}'..='\u{024F}').contains(&c) {
            latin += 1;
        } else if c.is_alphabetic() {
            other += 1;
        }
    }
    let letters = bengali + latin + other;
    if letters < 3 {
        return Lang::Unknown;
    }
    let share = |n: usize| n as f64 / letters as f64;
    if share(bengali) >= 0.8 {
        return Lang::Bn;
    }
    if share(bengali) >= 0.2 && share(latin) >= 0.2 {
        return Lang::Mixed;
    }
    if share(latin) >= 0.8 {
        // Short or technical English often gets low confidence; treat that as English.
        return match whatlang::detect(text) {
            Some(info)
                if info.lang() != whatlang::Lang::Eng && info.is_reliable() && latin >= 40 =>
            {
                Lang::Other(info.lang().code().to_owned())
            }
            _ => Lang::En,
        };
    }
    match whatlang::detect(text) {
        Some(info) if info.is_reliable() => Lang::Other(info.lang().code().to_owned()),
        _ => Lang::Unknown,
    }
}

/// The dominant language of a document, weighted by text length.
pub fn dominant<'a>(blocks: impl Iterator<Item = (&'a Lang, usize)>) -> Lang {
    let (mut en, mut bn) = (0usize, 0usize);
    for (lang, len) in blocks {
        match lang {
            Lang::En => en += len,
            Lang::Bn => bn += len,
            Lang::Mixed => {
                en += len / 2;
                bn += len / 2;
            }
            _ => {}
        }
    }
    match (en, bn) {
        (0, 0) => Lang::Unknown,
        (e, b) if b * 4 >= e && e * 4 >= b => Lang::Mixed,
        (e, b) if e > b => Lang::En,
        _ => Lang::Bn,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_scripts() {
        assert_eq!(
            detect("The user can reset their password by email."),
            Lang::En
        );
        assert_eq!(
            detect("ব্যবহারকারী ইমেইলের মাধ্যমে পাসওয়ার্ড রিসেট করতে পারবেন।"),
            Lang::Bn
        );
        assert_eq!(detect("লগইন পেজে Forgot Password বাটন থাকবে"), Lang::Mixed);
        assert_eq!(detect("42"), Lang::Unknown);
    }

    #[test]
    fn short_technical_english_is_english() {
        assert_eq!(detect("GET /api/v1/orders"), Lang::En);
    }

    #[test]
    fn other_latin_languages_are_not_called_english() {
        let fr = "Les utilisateurs peuvent réinitialiser leur mot de passe en recevant un courriel de confirmation.";
        assert_eq!(detect(fr), Lang::Other("fra".into()));
    }
}
