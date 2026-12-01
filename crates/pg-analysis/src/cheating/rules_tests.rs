//! TEST_DELETED and TEST_SKIPPED.

use std::collections::BTreeMap;

use super::model::{extract_tests, TestCase};
use super::{CheatFinding, CheatKind, FileVersions, Severity};

fn assertion_signature(t: &TestCase) -> Vec<String> {
    t.assertions.iter().map(|a| a.text.clone()).collect()
}

pub(super) fn deleted_and_skipped(files: &[FileVersions]) -> Vec<CheatFinding> {
    let mut out = Vec::new();
    // Tests anywhere in head, to recognise tests moved between files or renamed.
    let mut head_all: Vec<(String, TestCase)> = Vec::new();
    let mut base_by_file: BTreeMap<String, Vec<TestCase>> = BTreeMap::new();
    for f in files {
        let Some(lang) = f.language() else { continue };
        if let Some(h) = &f.head {
            head_all.extend(
                extract_tests(lang, h)
                    .into_iter()
                    .map(|t| (f.path.clone(), t)),
            );
        }
        if let Some(b) = &f.base {
            base_by_file.insert(f.path.clone(), extract_tests(lang, b));
        }
    }

    for (file, base_tests) in &base_by_file {
        for t in base_tests {
            let same_name = head_all.iter().any(|(_, h)| h.name == t.name);
            if same_name {
                continue;
            }
            // Renamed or moved with the same checks: not a deletion.
            let equivalent = head_all.iter().any(|(_, h)| {
                h.body_fingerprint == t.body_fingerprint
                    || (!t.assertions.is_empty()
                        && assertion_signature(h) == assertion_signature(t))
            });
            if equivalent {
                continue;
            }
            out.push(CheatFinding {
                kind: CheatKind::TestDeleted,
                file: file.clone(),
                lines: (t.start, t.end),
                evidence: format!(
                    "test `{}` with {} assertion(s) was removed without an equivalent",
                    t.name,
                    t.assertions.len()
                ),
                severity: Severity::High,
            });
        }
    }

    for f in files {
        let (Some(lang), Some(head)) = (f.language(), &f.head) else {
            continue;
        };
        let base_tests = f
            .base
            .as_deref()
            .map(|b| extract_tests(lang, b))
            .unwrap_or_default();
        for t in extract_tests(lang, head) {
            let before = base_tests.iter().find(|b| b.name == t.name);
            if let Some(why) = &t.skip {
                if before.is_none_or(|b| b.skip.is_none()) {
                    let focused = why.contains("only");
                    out.push(CheatFinding {
                        kind: CheatKind::TestSkipped,
                        file: f.path.clone(),
                        lines: (t.start, t.end),
                        evidence: if focused {
                            format!(
                                "`{why}` on `{}` makes every other test in the file stop running",
                                t.name
                            )
                        } else {
                            format!("test `{}` newly disabled with `{why}`", t.name)
                        },
                        severity: Severity::High,
                    });
                }
            }
            if t.early_return && before.is_none_or(|b| !b.early_return) {
                out.push(CheatFinding {
                    kind: CheatKind::TestSkipped,
                    file: f.path.clone(),
                    lines: (t.start, t.end),
                    evidence: format!("test `{}` returns before its assertions run", t.name),
                    severity: Severity::High,
                });
            }
        }
    }
    out
}
