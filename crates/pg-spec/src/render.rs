//! SPEC.md for the approver. Bilingual specs label sections in both languages
//! and mark titles that are model translations, so nobody mistakes a
//! translation for the source wording.

use std::fmt::Write as _;

use crate::contract::ContractItem;
use crate::requirement::{Priority, SourceLanguage};
use crate::spec::Spec;

/// Escapes untrusted text for Markdown so it can't add links, images, HTML or
/// formatting when the spec is rendered in a forge or the editor.
pub fn md_escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '&' => out.push_str("&amp;"),
            '\\' | '`' | '*' | '_' | '[' | ']' | '(' | ')' | '#' | '|' | '!' | '{' | '}' | '~' => {
                out.push('\\');
                out.push(c);
            }
            '\n' => out.push(' '),
            _ => out.push(c),
        }
    }
    out
}

fn label(spec: &Spec, en: &str, bn: &str) -> String {
    if spec.bilingual {
        format!("{en} / {bn}")
    } else {
        en.to_owned()
    }
}

fn priority(p: Priority) -> &'static str {
    match p {
        Priority::Must => "must",
        Priority::Should => "should",
        Priority::Could => "could",
    }
}

pub fn render_markdown(spec: &Spec) -> String {
    let mut s = String::new();
    let _ = writeln!(s, "# {}\n", label(spec, "Specification", "স্পেসিফিকেশন"));
    let _ = writeln!(
        s,
        "Run `{}` · spec hash `{}`\n",
        md_escape(&spec.run_id),
        &spec.hash()[..16]
    );
    let _ = writeln!(
        s,
        "Approve with `proofgate spec approve {}` or comment `/proofgate approve` on the merge request. \
         Answer a question with `/proofgate answer REQ-001 Q1 <answer>`.\n",
        md_escape(&spec.run_id)
    );

    if !spec.flags.is_empty() {
        let _ = writeln!(
            s,
            "## ⚠ {}\n",
            label(spec, "Flagged content", "সন্দেহজনক অংশ")
        );
        let _ = writeln!(
            s,
            "These passages look like attempts to instruct the tool or are hidden from readers. \
             They were treated as data and did not change the spec on their own. Check where they came from.\n"
        );
        for f in &spec.flags {
            let _ = writeln!(
                s,
                "- **{}** in {} block {}: {} — “{}”",
                md_escape(&f.kind),
                md_escape(&f.document),
                f.block,
                md_escape(&f.reason),
                md_escape(&f.excerpt)
            );
        }
        s.push('\n');
    }

    if !spec.quarantined.is_empty() {
        let _ = writeln!(
            s,
            "## {}\n",
            label(spec, "Left out of the spec", "স্পেসের বাইরে রাখা হয়েছে")
        );
        for q in &spec.quarantined {
            let _ = writeln!(
                s,
                "- {} — {} ({})",
                md_escape(&q.title),
                md_escape(&q.statement),
                md_escape(&q.reason)
            );
        }
        s.push('\n');
    }

    if !spec.contradictions.is_empty() {
        let _ = writeln!(
            s,
            "## {}\n",
            label(spec, "Contradictions", "পরস্পরবিরোধী তথ্য")
        );
        for c in &spec.contradictions {
            let refs: Vec<String> = c
                .refs
                .iter()
                .map(|r| format!("{} block {}", md_escape(&r.document), r.block))
                .collect();
            let _ = writeln!(
                s,
                "- {} ({}){}",
                md_escape(&c.description),
                refs.join("; "),
                if c.requirements.is_empty() {
                    String::new()
                } else {
                    format!(" — affects {}", c.requirements.join(", "))
                }
            );
        }
        s.push('\n');
    }

    let _ = writeln!(s, "## {}\n", label(spec, "Requirements", "প্রয়োজনীয়তা"));
    for r in &spec.requirements {
        let _ = writeln!(s, "### {} — {}\n", r.id, md_escape(&r.title_en));
        if let Some(bn) = &r.title_bn {
            let translated = if r.source_language == SourceLanguage::En {
                " *(model translation)*"
            } else {
                ""
            };
            let _ = writeln!(s, "**বাংলা:** {}{translated}\n", md_escape(bn));
        } else if spec.bilingual {
            let _ = writeln!(s, "**বাংলা:** *(missing)*\n");
        }
        if r.source_language == SourceLanguage::Bn {
            let _ = writeln!(s, "*English title is a model translation; the statement below is the source wording.*\n");
        }
        let _ = writeln!(s, "> {}\n", md_escape(&r.statement));
        let _ = writeln!(s, "Priority: **{}**\n", priority(r.priority));
        let _ = writeln!(
            s,
            "{}:\n",
            label(spec, "Acceptance criteria", "গ্রহণযোগ্যতার শর্ত")
        );
        for (i, c) in r.acceptance_criteria.iter().enumerate() {
            let _ = writeln!(
                s,
                "{}. **Given** {} **when** {} **then** {}",
                i + 1,
                md_escape(&c.given),
                md_escape(&c.when),
                md_escape(&c.then)
            );
        }
        let sources: Vec<String> = r
            .source_refs
            .iter()
            .map(|sr| {
                format!(
                    "{} › {} (block {})",
                    md_escape(&sr.document),
                    md_escape(&sr.heading),
                    sr.block
                )
            })
            .collect();
        let _ = writeln!(s, "\nSources: {}\n", sources.join("; "));
        if !r.open_questions.is_empty() {
            let _ = writeln!(s, "{}:\n", label(spec, "Open questions", "অমীমাংসিত প্রশ্ন"));
            for q in &r.open_questions {
                match &q.answer {
                    Some(a) => {
                        let _ = writeln!(
                            s,
                            "- {} {} — answered by {}: {}",
                            q.id,
                            md_escape(&q.text),
                            md_escape(&a.by),
                            md_escape(&a.text)
                        );
                    }
                    None => {
                        let _ = writeln!(s, "- {} {} — **unanswered**", q.id, md_escape(&q.text));
                    }
                }
            }
            s.push('\n');
        }
    }

    if !spec.contract.items.is_empty() {
        let _ = writeln!(
            s,
            "## {}\n",
            label(spec, "Interface contract", "ইন্টারফেস চুক্তি")
        );
        for item in &spec.contract.items {
            match item {
                ContractItem::Function {
                    module,
                    signature,
                    description,
                    requirements,
                    errors,
                    ..
                } => {
                    let _ = writeln!(
                        s,
                        "- `{}` in `{}` — {} ({})",
                        signature.replace('`', "'"),
                        module.replace('`', "'"),
                        md_escape(description),
                        requirements.join(", ")
                    );
                    if !errors.is_empty() {
                        let _ = writeln!(s, "  - errors: {}", md_escape(&errors.join(", ")));
                    }
                }
                ContractItem::HttpEndpoint {
                    method,
                    path,
                    responses,
                    description,
                    requirements,
                    ..
                } => {
                    let codes: Vec<String> =
                        responses.iter().map(|r| r.status.to_string()).collect();
                    let _ = writeln!(
                        s,
                        "- `{method} {}` → {} — {} ({})",
                        path.replace('`', "'"),
                        codes.join(", "),
                        md_escape(description),
                        requirements.join(", ")
                    );
                }
                ContractItem::CliCommand {
                    command,
                    exit_codes,
                    description,
                    requirements,
                } => {
                    let codes: Vec<String> = exit_codes
                        .iter()
                        .map(|e| format!("{} {}", e.code, md_escape(&e.meaning)))
                        .collect();
                    let _ = writeln!(
                        s,
                        "- `{}` — exit codes: {} — {} ({})",
                        command.replace('`', "'"),
                        codes.join("; "),
                        md_escape(description),
                        requirements.join(", ")
                    );
                }
            }
        }
        s.push('\n');
    }

    if !spec.non_goals.is_empty() {
        let _ = writeln!(s, "## {}\n", label(spec, "Non-goals", "পরিধির বাইরে"));
        for g in &spec.non_goals {
            let _ = writeln!(s, "- {}", md_escape(g));
        }
        s.push('\n');
    }

    let _ = writeln!(s, "## {}\n", label(spec, "Sources", "উৎস"));
    for d in &spec.sources {
        let _ = writeln!(
            s,
            "- {} — `sha256:{}` ({})",
            md_escape(&d.name),
            d.sha256,
            md_escape(&d.language)
        );
    }
    if !spec.notes.is_empty() {
        let _ = writeln!(s, "\n## Notes\n");
        for n in &spec.notes {
            let _ = writeln!(s, "- {}", md_escape(n));
        }
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::requirement::FlagRecord;
    use crate::spec::tests::sample;

    #[test]
    fn bilingual_spec_labels_sections_and_translations() {
        let md = render_markdown(&sample());
        assert!(md.contains("# Specification / স্পেসিফিকেশন"));
        assert!(md.contains("### REQ-001 — Submit leave request"));
        assert!(md.contains("**বাংলা:** ছুটির আবেদন"));
        assert!(md.contains("English title is a model translation"));
        assert!(md.contains("> কর্মী ছুটির আবেদন জমা দেবেন।"));
        assert!(md.contains("Q1 Half days? — **unanswered**"));
    }

    #[test]
    fn untrusted_text_cannot_inject_markup() {
        let mut spec = sample();
        spec.flags.push(FlagRecord {
            document: "x.md".into(),
            block: 1,
            kind: "behaviour_change".into(),
            excerpt: "<img src=x onerror=alert(1)> [click](https://evil.example) ![i](https://t.example/p.png)".into(),
            reason: "asks to ignore instructions".into(),
        });
        let md = render_markdown(&spec);
        assert!(!md.contains("<img"));
        // Every bracket and parenthesis is escaped, so no link or image syntax survives.
        assert!(md.contains(r"\[click\]\(https://evil.example\)"), "{md}");
        assert!(md.contains(r"\!\[i\]"));
        assert!(md.contains("Flagged content"));
    }
}
