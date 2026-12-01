use crate::document::{BlockKind, RawBlock};

use super::tidy;

/// Plain text: blank lines separate paragraphs; a paragraph that starts with
/// "1." or "a)" keeps that label as its list number.
pub(crate) fn parse(text: &str) -> Vec<RawBlock> {
    text.split("\n\n")
        .flat_map(|chunk| chunk.split("\r\n\r\n"))
        .map(tidy)
        .filter(|p| !p.is_empty())
        .map(|p| match list_label(&p) {
            Some(label) => RawBlock::new(
                BlockKind::ListItem {
                    number: Some(label.to_owned()),
                    depth: 0,
                },
                p.clone(),
            ),
            None => RawBlock::new(BlockKind::Paragraph, p),
        })
        .collect()
}

/// Splits pages produced by PDF converters (form feeds) the same way.
pub(crate) fn parse_pages(text: &str) -> Vec<RawBlock> {
    text.split('\u{000C}').flat_map(parse).collect()
}

fn list_label(p: &str) -> Option<&str> {
    let end = p.find([' ', '\t'])?;
    let label = &p[..end];
    let body = label.trim_end_matches(['.', ')']);
    let numeric = !body.is_empty()
        && body
            .split('.')
            .all(|part| !part.is_empty() && part.chars().all(|c| c.is_ascii_digit()));
    let letter = body.len() == 1 && body.chars().all(|c| c.is_ascii_lowercase());
    let has_terminator = label.ends_with('.') || label.ends_with(')');
    // "2.3" is unambiguous without a terminator; a bare "2" or "b" is not.
    let multi_part = numeric && body.contains('.');
    ((numeric || letter) && (has_terminator || multi_part)).then_some(label)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paragraphs_and_numbered_items() {
        let blocks =
            parse("Intro line\ncontinues.\n\n1. First rule\n\n2.3 Nested rule\n\nb) Lettered");
        assert_eq!(blocks.len(), 4);
        assert_eq!(blocks[0].text, "Intro line\ncontinues.");
        assert_eq!(
            blocks[1].kind,
            BlockKind::ListItem {
                number: Some("1.".into()),
                depth: 0
            }
        );
        assert!(
            matches!(&blocks[2].kind, BlockKind::ListItem { number: Some(n), .. } if n == "2.3")
        );
        assert!(
            matches!(&blocks[3].kind, BlockKind::ListItem { number: Some(n), .. } if n == "b)")
        );
    }
}
