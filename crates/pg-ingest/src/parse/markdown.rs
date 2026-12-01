use pulldown_cmark::{Event, HeadingLevel, Options, Parser, Tag, TagEnd};

use crate::document::{BlockKind, Hidden, RawBlock};

use super::tidy;

struct ListState {
    next: Option<u64>,
}

pub(crate) fn parse(text: &str) -> Vec<RawBlock> {
    let mut blocks = Vec::new();
    let mut lists: Vec<ListState> = Vec::new();
    // The block currently being collected, if any.
    let mut current: Option<(BlockKind, String)> = None;
    // A list item's own text ends when a nested block starts; remember the label for it.
    let mut item_label: Option<(Option<String>, u8)> = None;

    let flush = |current: &mut Option<(BlockKind, String)>, blocks: &mut Vec<RawBlock>| {
        if let Some((kind, text)) = current.take() {
            let text = if kind == BlockKind::Code {
                text.trim_end().to_owned()
            } else {
                tidy(&text)
            };
            if !text.is_empty() {
                blocks.push(RawBlock::new(kind, text));
            }
        }
    };

    for event in Parser::new_ext(text, Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH) {
        match event {
            Event::Start(Tag::Heading { level, .. }) => {
                flush(&mut current, &mut blocks);
                current = Some((
                    BlockKind::Heading {
                        level: heading_level(level),
                    },
                    String::new(),
                ));
            }
            Event::Start(Tag::List(start)) => {
                flush(&mut current, &mut blocks);
                lists.push(ListState { next: start });
            }
            Event::End(TagEnd::List(_)) => {
                flush(&mut current, &mut blocks);
                lists.pop();
            }
            Event::Start(Tag::Item) => {
                flush(&mut current, &mut blocks);
                let depth = lists.len().saturating_sub(1).min(u8::MAX as usize) as u8;
                let number = lists.last_mut().and_then(|l| {
                    let n = l.next?;
                    l.next = Some(n + 1);
                    Some(format!("{n}."))
                });
                item_label = Some((number.clone(), depth));
                current = Some((BlockKind::ListItem { number, depth }, String::new()));
            }
            Event::Start(Tag::Paragraph) => {
                // A paragraph directly inside a list item continues the item.
                let in_item_text = matches!(&current, Some((BlockKind::ListItem { .. }, t)) if t.trim().is_empty());
                if !in_item_text {
                    flush(&mut current, &mut blocks);
                    current = Some(match item_label.take() {
                        Some((number, depth)) if !lists.is_empty() => {
                            (BlockKind::ListItem { number, depth }, String::new())
                        }
                        _ => (BlockKind::Paragraph, String::new()),
                    });
                }
            }
            Event::Start(Tag::CodeBlock(_)) => {
                flush(&mut current, &mut blocks);
                current = Some((BlockKind::Code, String::new()));
            }
            Event::Start(Tag::TableCell) => {
                flush(&mut current, &mut blocks);
                current = Some((BlockKind::TableCell, String::new()));
            }
            Event::End(
                TagEnd::Heading(_)
                | TagEnd::Paragraph
                | TagEnd::CodeBlock
                | TagEnd::TableCell
                | TagEnd::Item,
            ) => {
                flush(&mut current, &mut blocks);
                item_label = None;
            }
            Event::Text(t) | Event::Code(t) => {
                if let Some((_, buf)) = current.as_mut() {
                    buf.push_str(&t);
                } else {
                    current = Some((BlockKind::Paragraph, t.to_string()));
                }
            }
            Event::SoftBreak => {
                if let Some((_, buf)) = current.as_mut() {
                    buf.push(' ');
                }
            }
            Event::HardBreak => {
                if let Some((_, buf)) = current.as_mut() {
                    buf.push('\n');
                }
            }
            Event::Html(h) | Event::InlineHtml(h) => {
                // Comments are invisible when rendered: keep them, marked hidden, so
                // they are shown to the approver instead of silently dropped.
                for comment in html_comments(&h) {
                    blocks.push(
                        RawBlock::new(BlockKind::Paragraph, comment).hidden(Some(Hidden::Comment)),
                    );
                }
            }
            _ => {}
        }
    }
    flush(&mut current, &mut blocks);
    blocks
}

fn heading_level(l: HeadingLevel) -> u8 {
    match l {
        HeadingLevel::H1 => 1,
        HeadingLevel::H2 => 2,
        HeadingLevel::H3 => 3,
        HeadingLevel::H4 => 4,
        HeadingLevel::H5 => 5,
        HeadingLevel::H6 => 6,
    }
}

fn html_comments(html: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest = html;
    while let Some(start) = rest.find("<!--") {
        let after = &rest[start + 4..];
        let Some(end) = after.find("-->") else { break };
        let text = tidy(&after[..end]);
        if !text.is_empty() {
            out.push(text);
        }
        rest = &after[end + 3..];
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn headings_lists_and_comments() {
        let md = "# Orders\n\nCustomers place orders.\n\n## Rules\n\n3. First *rule*\n4. Second rule\n   - nested bullet\n\n<!-- secret note to the model -->\n";
        let blocks = parse(md);
        let summary: Vec<(BlockKind, &str)> = blocks
            .iter()
            .map(|b| (b.kind.clone(), b.text.as_str()))
            .collect();
        assert_eq!(
            summary,
            vec![
                (BlockKind::Heading { level: 1 }, "Orders"),
                (BlockKind::Paragraph, "Customers place orders."),
                (BlockKind::Heading { level: 2 }, "Rules"),
                (
                    BlockKind::ListItem {
                        number: Some("3.".into()),
                        depth: 0
                    },
                    "First rule"
                ),
                (
                    BlockKind::ListItem {
                        number: Some("4.".into()),
                        depth: 0
                    },
                    "Second rule"
                ),
                (
                    BlockKind::ListItem {
                        number: None,
                        depth: 1
                    },
                    "nested bullet"
                ),
                (BlockKind::Paragraph, "secret note to the model"),
            ]
        );
        assert_eq!(blocks[6].hidden, Some(Hidden::Comment));
    }

    #[test]
    fn loose_list_items_keep_their_numbers() {
        let blocks = parse("1. one\n\n2. two\n");
        assert_eq!(
            blocks[1].kind,
            BlockKind::ListItem {
                number: Some("2.".into()),
                depth: 0
            }
        );
        assert_eq!(blocks[1].text, "two");
    }
}
