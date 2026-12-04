//! Business rules a change alters inside existing functions.
//!
//! Tests can all pass while a rule changes silently: a threshold moves from
//! 100 to 1000, `>` becomes `>=`, a validation or an audit call disappears.
//! Nobody notices when no test pins the old rule. This module finds those
//! edits in functions that exist on both sides, by diffing each function's
//! lines; the mutation step then puts each one back and runs the tests, so
//! the report can say whether any test tells the old rule from the new one.
//!
//! A changed rule is not a defect: it may be the point of the change. It is
//! listed so a person confirms it, and so a rule no test checks is visible.

use std::collections::BTreeSet;
use std::sync::LazyLock;

use regex::Regex;
use serde::{Deserialize, Serialize};

use crate::blindspots::ext;
use crate::blindspots::{batch_or_dev_path, is_source, is_test_path};
use crate::cheating::FileVersions;
use crate::diff::ChangedLines;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RuleChangeKind {
    /// A check that stopped the function (raise, throw, return) is gone.
    GuardRemoved,
    /// `<` and `<=`, `>` and `>=`, `==` and `!=` swapped.
    BoundaryChanged,
    /// A number or a literal value changed: a threshold, rate, limit, status.
    ValueChanged,
    /// A condition was rewritten or removed.
    ConditionChanged,
    /// A parameter's default value changed.
    DefaultChanged,
    /// The error raised changed or is no longer raised.
    ErrorChanged,
    /// A call with an effect (save, send, audit, validate, ...) is gone.
    EffectRemoved,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuleChange {
    pub file: String,
    pub function: String,
    pub kind: RuleChangeKind,
    /// Head line of the new version, or of the place the old one was.
    pub line: u32,
    pub before: String,
    pub after: String,
    /// The head file with only this change put back, so the tests can be
    /// run against the old rule. None when it cannot be put back by itself.
    #[serde(skip)]
    pub reverted: Option<String>,
    /// For a removed effect: a function this change added, called where the
    /// effect was, that writes the same thing (`user.save()` replaced by
    /// `update_is_staff(user, ...)`). The effect moved rather than vanished.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub moved_to: Option<String>,
}

/// Most changes reported per file and in total; past that, the change is a
/// rewrite and the reviewers read it whole.
const PER_FILE: usize = 6;
const TOTAL: usize = 24;
/// A function with more changed lines than this was rewritten, not tuned.
const REWRITE_LINES: usize = 80;

static CONDITION: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(r"^(?:\}\s*)?(?:if|elif|else\s+if|elsif|unless|while|when|guard|case|assert|require|check|precondition)\b|\?\s*[^:]+:|^\s*(?:if|unless)\s*\(").ok()
});
static EXIT: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(r"^(?:raise|throw|return|abort|panic!|bail!|exit|die|fail|continue|break)\b|\berr(?:or)?s?\.New\(|return\s+Err\(|^throw new\b|ValidationError|abort_unless|abort_if").ok()
});
static ERROR: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(r"\b(?:raise|throw)\s+(?:new\s+)?\\?([A-Za-z_][\w.:\\]*)|\b(?:bail!|panic!)|return\s+Err\(\s*([A-Za-z_][\w:]*)").ok()
});
static NUMBER: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"\b\d[\d_]*(?:\.\d+)?(?:e[+-]?\d+)?\b").ok());
static STRING: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r#""(?:[^"\\]|\\.)*"|'(?:[^'\\]|\\.)*'"#).ok());
static COMPARE: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"\s(?:===|!==|<=|>=|==|!=|<|>)\s").ok());
static CALL: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(r"([A-Za-z_][\w]*)\s*\(").ok());
static DEFAULT: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"(\w+)\s*(?::\s*[^=,()]+)?=\s*([^,()]+)").ok());

/// Calls whose disappearance changes what the function does to the world.
const EFFECTS: &[&str] = &[
    "save",
    "commit",
    "flush",
    "persist",
    "insert",
    "update",
    "delete",
    "remove",
    "publish",
    "emit",
    "send",
    "notify",
    "dispatch",
    "enqueue",
    "schedule",
    "audit",
    "record",
    "charge",
    "refund",
    "capture",
    "debit",
    "credit",
    "lock",
    "unlock",
    "release",
    "acquire",
    "validate",
    "verify",
    "check",
    "authorize",
    "authorise",
    "authenticate",
    "ensure",
    "require",
    "assert",
    "invalidate",
    "evict",
    "clear",
    "revoke",
    "grant",
    "deny",
    "reserve",
    "decrement",
    "increment",
    "apply",
    "sanitize",
    "sanitise",
    "escape",
    "close",
    "rollback",
];

/// Lines whose literals are words for people, not rules.
const MESSAGE_ONLY: &[&str] = &[
    "log",
    "logger",
    "print",
    "console.",
    "println",
    "printf",
    "puts ",
    "echo ",
    "warn(",
    "debug(",
    "info(",
    "trace(",
    "message",
    "msg",
    "help_text",
    "verbose_name",
    "label",
    "description",
    "title",
    "placeholder",
    "_(\"",
    "gettext",
    "i18n",
    "t(\"",
    "__(\"",
    "__('",
    "_('",
    "t('",
    "trans(",
    "'note'",
    "\"note\"",
    "'comment'",
    "tooltip",
];

fn norm(line: &str) -> String {
    line.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn is_message(line: &str) -> bool {
    let l = line.to_ascii_lowercase();
    MESSAGE_ONLY.iter().any(|m| l.contains(m))
}

fn is_condition(line: &str) -> bool {
    CONDITION.as_ref().is_some_and(|r| r.is_match(line.trim()))
}

fn exits_inline(line: &str) -> bool {
    static INLINE: LazyLock<Option<Regex>> = LazyLock::new(|| {
        Regex::new(r"[):]\s*(?:\{\s*)?(?:return|throw|raise|continue|break)\b").ok()
    });
    INLINE.as_ref().is_some_and(|r| r.is_match(line))
}

fn is_exit(line: &str) -> bool {
    EXIT.as_ref().is_some_and(|r| r.is_match(line.trim()))
}

fn replace_all(re: &Option<Regex>, s: &str, with: &str) -> String {
    re.as_ref()
        .map_or_else(|| s.to_owned(), |r| r.replace_all(s, with).into_owned())
}

/// JavaScript and TypeScript class methods (`start(): this {`, `async
/// #run(x) {`), which the top-level definition patterns leave out.
static CLASS_METHODS: LazyLock<Vec<(&'static [&'static str], Regex)>> = LazyLock::new(|| {
    Regex::new(
        r"^\s+(?:(?:public|private|protected|static|async|override|readonly|get|set|abstract)\s+)*\*?#?(?P<name>[A-Za-z_$][\w$]*)\s*(?:<[^>]*>)?\s*\([^)]*\)\s*(?::\s*[^={;]+)?\{\s*$",
    )
    .ok()
    .map(|r| {
        let exts: &'static [&'static str] = &["js", "jsx", "mjs", "cjs", "ts", "tsx", "mts", "cts"];
        vec![(exts, r)]
    })
    .unwrap_or_default()
});

/// Functions and methods in a file as (name, first line, last line), by
/// indentation in Python and Ruby and by matching braces elsewhere. Text,
/// not a parser, so it works for every language the leads cover.
pub fn function_spans(path: &str, src: &str) -> Vec<(String, u32, u32)> {
    let e = ext(path);
    let lines: Vec<&str> = src.lines().collect();
    let indent = |l: &str| l.len() - l.trim_start().len();
    // Strings and line comments removed once per file, so finding each
    // function's closing brace does not redo it per function.
    let brace = !matches!(e, "py" | "rb");
    let code: Vec<String> = if brace {
        lines
            .iter()
            .map(|l| {
                let c = STRING.as_ref().map_or_else(
                    || (*l).to_owned(),
                    |r| r.replace_all(l, "\"\"").into_owned(),
                );
                c.split("//").next().unwrap_or("").to_owned()
            })
            .collect()
    } else {
        Vec::new()
    };
    let mut out = Vec::new();
    for (exts, re) in crate::blindspots::DEFINITIONS
        .iter()
        .chain(CLASS_METHODS.iter())
    {
        if !exts.contains(&e) {
            continue;
        }
        for (i, line) in lines.iter().enumerate() {
            let Some(name) = re.captures(line).and_then(|c| {
                c.iter()
                    .skip(1)
                    .flatten()
                    .next()
                    .map(|m| m.as_str().to_owned())
            }) else {
                continue;
            };
            // `if (x) {` has the shape of a method.
            if matches!(
                name.as_str(),
                "if" | "for"
                    | "while"
                    | "switch"
                    | "catch"
                    | "with"
                    | "function"
                    | "return"
                    | "else"
            ) {
                continue;
            }
            let end = match e {
                "py" => {
                    // The body starts after the signature's closing `:`.
                    let Some(sig_end) =
                        (i..lines.len().min(i + 30)).find(|&k| lines[k].trim_end().ends_with(':'))
                    else {
                        continue;
                    };
                    let base = indent(line);
                    let mut last = sig_end;
                    for (k, l) in lines.iter().enumerate().skip(sig_end + 1) {
                        if l.trim().is_empty() {
                            continue;
                        }
                        if indent(l) <= base {
                            break;
                        }
                        last = k;
                    }
                    last
                }
                "rb" => {
                    let base = indent(line);
                    match lines
                        .iter()
                        .enumerate()
                        .skip(i + 1)
                        .find(|(_, l)| l.trim() == "end" && indent(l) == base)
                    {
                        Some((k, _)) => k,
                        None => continue,
                    }
                }
                _ => match brace_end(&code, i) {
                    Some(k) => k,
                    None => continue,
                },
            };
            out.push((name, i as u32 + 1, end as u32 + 1));
        }
    }
    out.sort_by_key(|(_, s, _)| *s);
    out.dedup_by_key(|(_, s, _)| *s);
    out
}

/// The line holding the brace that closes the body opened on or after
/// `start`; None for a declaration without a body.
fn brace_end(code: &[String], start: usize) -> Option<usize> {
    let mut depth = 0i32;
    let mut opened = false;
    for (k, code) in code.iter().enumerate().skip(start).take(2000) {
        for ch in code.chars() {
            match ch {
                '{' => {
                    depth += 1;
                    opened = true;
                }
                '}' => depth -= 1,
                ';' if !opened && depth == 0 && k == start => return None,
                _ => {}
            }
        }
        if opened && depth <= 0 {
            return Some(k);
        }
        if !opened && k > start + 8 {
            return None;
        }
    }
    None
}

fn error_name(line: &str) -> Option<String> {
    let c = ERROR.as_ref()?.captures(line)?;
    // `\\Magento\\...\\LocalizedException` and `LocalizedException` are one type.
    Some(c.get(1).or_else(|| c.get(2)).map_or_else(
        || "panic".to_owned(),
        |m| {
            m.as_str()
                .rsplit(['\\', '.', ':'])
                .next()
                .unwrap_or(m.as_str())
                .to_owned()
        },
    ))
}

fn effect_calls(line: &str) -> Vec<String> {
    let Some(re) = CALL.as_ref() else {
        return Vec::new();
    };
    re.captures_iter(line)
        .map(|c| c[1].to_owned())
        .filter(|name| {
            let lower = name.to_ascii_lowercase();
            EFFECTS.iter().any(|e| {
                lower == *e
                    || lower.starts_with(&format!("{e}_"))
                    || (lower.starts_with(e)
                        && name[e.len()..].starts_with(|c: char| c.is_ascii_uppercase()))
            })
        })
        .collect()
}

/// One edit between two runs of equal lines: base lines removed and head
/// lines added, as indices into each side.
struct Hunk {
    removed: Vec<usize>,
    added: Vec<usize>,
    /// Head index the removed lines stood before.
    at: usize,
}

/// Line diff by longest common subsequence on normalised lines.
fn hunks(base: &[String], head: &[String]) -> Vec<Hunk> {
    let (n, m) = (base.len(), head.len());
    let mut lcs = vec![vec![0u16; m + 1]; n + 1];
    for i in (0..n).rev() {
        for j in (0..m).rev() {
            lcs[i][j] = if base[i] == head[j] {
                lcs[i + 1][j + 1] + 1
            } else {
                lcs[i + 1][j].max(lcs[i][j + 1])
            };
        }
    }
    let (mut i, mut j) = (0, 0);
    let mut out = Vec::new();
    let mut cur = Hunk {
        removed: Vec::new(),
        added: Vec::new(),
        at: 0,
    };
    let flush = |cur: &mut Hunk, out: &mut Vec<Hunk>, at: usize| {
        if !cur.removed.is_empty() || !cur.added.is_empty() {
            out.push(std::mem::replace(
                cur,
                Hunk {
                    removed: Vec::new(),
                    added: Vec::new(),
                    at,
                },
            ));
        } else {
            cur.at = at;
        }
    };
    while i < n || j < m {
        if i < n && j < m && base[i] == head[j] {
            i += 1;
            j += 1;
            flush(&mut cur, &mut out, j);
        } else if j < m && (i == n || lcs[i][j + 1] >= lcs[i + 1][j]) {
            if cur.removed.is_empty() && cur.added.is_empty() {
                cur.at = j;
            }
            cur.added.push(j);
            j += 1;
        } else {
            if cur.removed.is_empty() && cur.added.is_empty() {
                cur.at = j;
            }
            cur.removed.push(i);
            i += 1;
        }
    }
    flush(&mut cur, &mut out, j);
    out
}

/// The head file with head lines `[from, to)` replaced by `with`.
fn splice(head: &[&str], from: usize, to: usize, with: &[&str]) -> String {
    let mut out: Vec<&str> = Vec::with_capacity(head.len() + with.len());
    out.extend_from_slice(&head[..from]);
    out.extend_from_slice(with);
    out.extend_from_slice(&head[to.min(head.len())..]);
    let mut s = out.join("\n");
    s.push('\n');
    s
}

/// Two lines that differ only in what `strip` removes, and do differ there.
fn differs_only(re: &Option<Regex>, a: &str, b: &str) -> bool {
    a != b && replace_all(re, a, "\u{1}") == replace_all(re, b, "\u{1}")
}

fn function_changes(
    file: &str,
    name: &str,
    base_all: &[&str],
    head_all: &[&str],
    (bs, be): (usize, usize),
    (hs, he): (usize, usize),
) -> Vec<RuleChange> {
    let base: Vec<String> = base_all[bs..be].iter().map(|l| norm(l)).collect();
    let head: Vec<String> = head_all[hs..he].iter().map(|l| norm(l)).collect();
    if base.len() > 600 || head.len() > 600 {
        return Vec::new();
    }
    let hs_list = hunks(&base, &head);
    let changed: usize = hs_list
        .iter()
        .map(|h| h.removed.len() + h.added.len())
        .sum();
    if changed == 0 || changed > REWRITE_LINES {
        return Vec::new();
    }
    let head_text = head.join("\n");
    let mut out = Vec::new();
    let change = |kind, line: usize, before: &str, after: &str, reverted| RuleChange {
        file: file.to_owned(),
        function: name.to_owned(),
        kind,
        line: (hs + line + 1) as u32,
        before: before.to_owned(),
        after: after.to_owned(),
        reverted,
        moved_to: None,
    };
    for h in &hs_list {
        let mut used_added: BTreeSet<usize> = BTreeSet::new();
        let mut used_removed: BTreeSet<usize> = BTreeSet::new();
        // Pairs that differ only in an operator or a literal.
        for &r in &h.removed {
            let b = &base[r];
            if b.is_empty() || b.starts_with("//") || b.starts_with('#') {
                continue;
            }
            for &a in &h.added {
                if used_added.contains(&a) {
                    continue;
                }
                let n = &head[a];
                let kind = if differs_only(&COMPARE, b, n) {
                    Some(RuleChangeKind::BoundaryChanged)
                } else if differs_only(&NUMBER, b, n)
                    || (differs_only(&STRING, b, n) && !is_message(b) && error_name(b).is_none())
                {
                    let sig = a == 0 && r == 0;
                    Some(if sig {
                        RuleChangeKind::DefaultChanged
                    } else {
                        RuleChangeKind::ValueChanged
                    })
                } else if is_condition(b) && is_condition(n) && same_subject(b, n) {
                    Some(RuleChangeKind::ConditionChanged)
                } else if let (Some(eb), Some(en)) = (error_name(b), error_name(n)) {
                    (eb != en).then_some(RuleChangeKind::ErrorChanged)
                } else {
                    None
                };
                if let Some(kind) = kind {
                    used_added.insert(a);
                    used_removed.insert(r);
                    let reverted = splice(head_all, hs + a, hs + a + 1, &[base_all[bs + r]]);
                    out.push(change(kind, a, b, n, Some(reverted)));
                    break;
                }
            }
        }
        // Signature defaults rewritten with other edits on the same line.
        if let (Some(&0), Some(&0)) = (h.removed.first(), h.added.first()) {
            if !used_removed.contains(&0) {
                if let Some(d) = default_change(&base[0], &head[0]) {
                    used_removed.insert(0);
                    let reverted = splice(head_all, hs, hs + 1, &[base_all[bs]]);
                    out.push(change(
                        RuleChangeKind::DefaultChanged,
                        0,
                        &d.0,
                        &d.1,
                        Some(reverted),
                    ));
                }
            }
        }
        // Checks that are gone: a condition followed by an exit.
        let removed: Vec<usize> = h
            .removed
            .iter()
            .copied()
            .filter(|r| !used_removed.contains(r))
            .collect();
        let mut k = 0;
        while k < removed.len() {
            let r = removed[k];
            let b = &base[r];
            if is_condition(b) {
                // The run of consecutive removed lines from here.
                let mut end = k + 1;
                while end < removed.len() && removed[end] == removed[end - 1] + 1 && end - k < 12 {
                    end += 1;
                }
                let block: Vec<usize> = removed[k..end].to_vec();
                // `if (x === null) return 0;` exits on the condition's own line.
                let exits = block.iter().any(|&i| is_exit(&base[i])) || exits_inline(b);
                let replaced = h.added.iter().any(|a| {
                    !used_added.contains(a) && is_condition(&head[*a]) && same_subject(b, &head[*a])
                });
                if exits && !replaced {
                    let lines: Vec<&str> = block.iter().map(|&i| base_all[bs + i]).collect();
                    let reverted = splice(head_all, hs + h.at, hs + h.at, &lines);
                    out.push(change(
                        RuleChangeKind::GuardRemoved,
                        h.at.min(head.len().saturating_sub(1)),
                        &lines.iter().map(|l| l.trim()).collect::<Vec<_>>().join(" "),
                        "",
                        Some(reverted),
                    ));
                    for i in &block {
                        used_removed.insert(*i);
                    }
                    k = end;
                    continue;
                }
                if !replaced && h.added.is_empty() {
                    out.push(change(
                        RuleChangeKind::ConditionChanged,
                        h.at.min(head.len().saturating_sub(1)),
                        b,
                        "",
                        None,
                    ));
                    used_removed.insert(r);
                }
            }
            k += 1;
        }
        // Errors no longer raised, and effects no longer performed.
        for &r in &h.removed {
            if used_removed.contains(&r) {
                continue;
            }
            let b = &base[r];
            if let Some(e) = error_name(b) {
                if !head_text.contains(&e) {
                    let reverted = splice(head_all, hs + h.at, hs + h.at, &[base_all[bs + r]]);
                    out.push(change(
                        RuleChangeKind::ErrorChanged,
                        h.at.min(head.len().saturating_sub(1)),
                        b,
                        "",
                        Some(reverted),
                    ));
                    continue;
                }
            }
            for call in effect_calls(b) {
                if !head_text.contains(&format!("{call}("))
                    && !head_text.contains(&format!("{call} ("))
                {
                    let reverted = (!b.ends_with('{') && !b.ends_with(':'))
                        .then(|| splice(head_all, hs + h.at, hs + h.at, &[base_all[bs + r]]));
                    out.push(change(
                        RuleChangeKind::EffectRemoved,
                        h.at.min(head.len().saturating_sub(1)),
                        b,
                        "",
                        reverted,
                    ));
                    break;
                }
            }
        }
    }
    out
}

/// Conditions on the same thing: they share a name other than keywords.
fn same_subject(a: &str, b: &str) -> bool {
    let words = |s: &str| -> BTreeSet<String> {
        s.split(|c: char| !c.is_alphanumeric() && c != '_')
            .filter(|w| w.len() > 2 && !w.chars().all(|c| c.is_ascii_digit()))
            .filter(|w| {
                !matches!(
                    *w,
                    "if" | "elif"
                        | "else"
                        | "while"
                        | "and"
                        | "not"
                        | "None"
                        | "null"
                        | "nil"
                        | "self"
                        | "this"
                        | "true"
                        | "false"
                        | "True"
                        | "False"
                        | "return"
                        | "unless"
                        | "elsif"
                )
            })
            .map(str::to_owned)
            .collect()
    };
    let (wa, wb) = (words(a), words(b));
    wa.intersection(&wb).next().is_some()
}

/// A default value that differs between two signatures: (old, new).
fn default_change(base: &str, head: &str) -> Option<(String, String)> {
    let re = DEFAULT.as_ref()?;
    let defaults = |s: &str| -> Vec<(String, String)> {
        let inner = s.split_once('(').map_or("", |(_, r)| r);
        re.captures_iter(inner)
            .map(|c| (c[1].to_owned(), c[2].trim().to_owned()))
            .collect()
    };
    let (b, h) = (defaults(base), defaults(head));
    b.iter().find_map(|(name, old)| {
        h.iter()
            .find(|(n, _)| n == name)
            .filter(|(_, new)| new != old)
            .map(|(_, new)| (format!("{name}={old}"), format!("{name}={new}")))
    })
}

impl RuleChangeKind {
    pub fn describe(self) -> &'static str {
        match self {
            RuleChangeKind::GuardRemoved => "check removed",
            RuleChangeKind::BoundaryChanged => "boundary changed",
            RuleChangeKind::ValueChanged => "value changed",
            RuleChangeKind::ConditionChanged => "condition changed",
            RuleChangeKind::DefaultChanged => "default changed",
            RuleChangeKind::ErrorChanged => "error changed",
            RuleChangeKind::EffectRemoved => "effect removed",
        }
    }
}

/// `before -> after` for people, with "(removed)" for a deletion.
pub fn summary(c: &RuleChange) -> String {
    let short = |s: &str| -> String {
        let s = s.trim();
        if s.chars().count() > 90 {
            format!("{}...", s.chars().take(87).collect::<String>())
        } else {
            s.to_owned()
        }
    };
    if let (true, Some(helper)) = (c.after.is_empty(), &c.moved_to) {
        format!("{} (moved into new {helper}())", short(&c.before))
    } else if c.after.is_empty() {
        format!("{} (removed)", short(&c.before))
    } else {
        format!("{} -> {}", short(&c.before), short(&c.after))
    }
}

/// Rule changes in functions that exist on both sides and have changed lines.
pub fn rule_changes(files: &[FileVersions], changed: &ChangedLines) -> Vec<RuleChange> {
    let mut out = Vec::new();
    // Lines next to a removal count: a check deleted outright changes no
    // line that is still there.
    let all_touched = changed.touched();
    for f in files {
        let (Some(base), Some(head), Some(touched)) = (&f.base, &f.head, all_touched.get(&f.path))
        else {
            continue;
        };
        if !is_source(&f.path) || is_test_path(&f.path) || batch_or_dev_path(&f.path) {
            continue;
        }
        if crate::generated::skipped(&f.path, Some(head), None).is_some() {
            continue;
        }
        let base_defs = function_spans(&f.path, base);
        let head_defs = function_spans(&f.path, head);
        let (base_all, head_all): (Vec<&str>, Vec<&str>) =
            (base.lines().collect(), head.lines().collect());
        let mut per_file = Vec::new();
        for (name, s, e) in &head_defs {
            if !touched.iter().any(|l| l >= s && l <= e) {
                continue;
            }
            // Only innermost definitions: a class's span holds its methods.
            if head_defs.iter().any(|(n, s2, e2)| {
                n != name
                    && s2 >= s
                    && e2 <= e
                    && (s2, e2) != (s, e)
                    && touched.iter().any(|l| l >= s2 && l <= e2)
            }) {
                continue;
            }
            // Same-named functions (`cmp` in several `impl`s, overloads) are
            // paired by their order in the file when both sides have as many.
            let matches: Vec<_> = base_defs.iter().filter(|(n, _, _)| n == name).collect();
            let in_head: Vec<_> = head_defs.iter().filter(|(n, _, _)| n == name).collect();
            let Some(nth) = in_head.iter().position(|(_, s2, _)| s2 == s) else {
                continue;
            };
            if matches.len() != in_head.len() {
                continue;
            }
            let Some((_, bs, be)) = matches.get(nth) else {
                continue;
            };
            per_file.extend(function_changes(
                &f.path,
                name,
                &base_all,
                &head_all,
                (*bs as usize - 1, (*be as usize).min(base_all.len())),
                (*s as usize - 1, (*e as usize).min(head_all.len())),
            ));
        }
        per_file.truncate(PER_FILE);
        out.extend(per_file);
        if out.len() >= TOTAL {
            out.truncate(TOTAL);
            break;
        }
    }
    mark_moved_effects(files, &mut out);
    out
}

static WRITES: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(
        r"(?i)\b(?:save|update|insert|delete|remove|create|persist|merge|flush|commit|write|send|publish|emit|put|post|execute|exec)\w*\s*\(",
    )
    .ok()
});

static CALLED: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"\b([A-Za-z_][A-Za-z0-9_]*)\s*\(").ok());

/// Marks removed effects whose work a function added by the same change now
/// does: called in the function that lost the effect, writing, and naming
/// what the effect named (`is_staff` in `user.save(update_fields=["is_staff"])`).
fn mark_moved_effects(files: &[FileVersions], changes: &mut [RuleChange]) {
    let (Some(writes), Some(called)) = (WRITES.as_ref(), CALLED.as_ref()) else {
        return;
    };
    // Functions the change added, anywhere in it, with their bodies.
    let mut added: Vec<(String, String)> = Vec::new();
    for f in files {
        let Some(head) = &f.head else {
            continue;
        };
        let before: BTreeSet<String> = f
            .base
            .as_deref()
            .map(|b| {
                function_spans(&f.path, b)
                    .into_iter()
                    .map(|d| d.0)
                    .collect()
            })
            .unwrap_or_default();
        let lines: Vec<&str> = head.lines().collect();
        for (name, s, e) in function_spans(&f.path, head) {
            if before.contains(&name) {
                continue;
            }
            let body = lines
                .get(s.saturating_sub(1) as usize..(e as usize).min(lines.len()))
                .unwrap_or_default()
                .join("\n");
            added.push((name, body));
        }
    }
    if added.is_empty() {
        return;
    }
    let words = |s: &str| -> BTreeSet<String> {
        s.split(|c: char| !c.is_alphanumeric() && c != '_')
            .filter(|w| w.len() >= 3 && !w.chars().all(|c| c.is_ascii_digit()))
            .map(str::to_ascii_lowercase)
            .collect()
    };
    for c in changes
        .iter_mut()
        .filter(|c| c.kind == RuleChangeKind::EffectRemoved)
    {
        let Some(head) = files
            .iter()
            .find(|f| f.path == c.file)
            .and_then(|f| f.head.as_deref())
        else {
            continue;
        };
        let lines: Vec<&str> = head.lines().collect();
        let body: String = function_spans(&c.file, head)
            .iter()
            .filter(|d| d.0 == c.function)
            .flat_map(|&(_, s, e)| {
                lines
                    .get(s.saturating_sub(1) as usize..(e as usize).min(lines.len()))
                    .unwrap_or_default()
                    .to_vec()
            })
            .collect::<Vec<_>>()
            .join("\n");
        let calls: BTreeSet<&str> = called
            .captures_iter(&body)
            .filter_map(|m| m.get(1).map(|g| g.as_str()))
            .collect();
        let named: BTreeSet<String> = words(&c.before)
            .into_iter()
            .filter(|w| !writes.is_match(&format!("{w}(")))
            .collect();
        c.moved_to = added
            .iter()
            .find(|(name, helper)| {
                *name != c.function
                    && calls.contains(name.as_str())
                    && writes.is_match(helper)
                    && words(helper).iter().any(|w| named.contains(w))
            })
            .map(|(name, _)| name.clone());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(path: &str, base: &str, head: &str) -> Vec<RuleChange> {
        let f = FileVersions {
            path: path.into(),
            base: Some(base.into()),
            head: Some(head.into()),
        };
        let changed = ChangedLines {
            files: [(path.to_owned(), (1..=head.lines().count() as u32).collect())].into(),
            ..Default::default()
        };
        rule_changes(&[f], &changed)
    }

    fn kinds(v: &[RuleChange]) -> Vec<RuleChangeKind> {
        v.iter().map(|c| c.kind).collect()
    }

    const BASE: &str = "def discount(order, tier=\"silver\"):\n    if order.total <= 0:\n        raise ValueError(\"empty order\")\n    rate = 0.10\n    if order.total > 100:\n        rate = 0.15\n    audit_log(order, rate)\n    return order.total * rate\n";

    #[test]
    fn a_moved_threshold_and_boundary_are_found_and_can_be_put_back() {
        let head = BASE.replace("> 100", ">= 1000");
        let c = run("shop/pricing.py", BASE, &head);
        assert_eq!(kinds(&c), [RuleChangeKind::ConditionChanged], "{c:?}");
        let head = BASE.replace("> 100", ">= 100");
        let c = run("shop/pricing.py", BASE, &head);
        assert_eq!(kinds(&c), [RuleChangeKind::BoundaryChanged]);
        assert_eq!(c[0].line, 5);
        assert_eq!(c[0].reverted.as_deref(), Some(BASE));
        let head = BASE.replace("0.15", "0.20");
        let c = run("shop/pricing.py", BASE, &head);
        assert_eq!(kinds(&c), [RuleChangeKind::ValueChanged]);
        assert_eq!(
            (c[0].before.as_str(), c[0].after.as_str()),
            ("rate = 0.15", "rate = 0.20")
        );
    }

    #[test]
    fn class_methods_and_same_named_functions_are_compared() {
        let base = "export class Queue {\n  start(): this {\n    if (!this.#isPaused) {\n      return this;\n    }\n    this.#isPaused = false;\n    return this;\n  }\n}\n";
        let head = base.replace(
            "    if (!this.#isPaused) {\n      return this;\n    }\n",
            "",
        );
        assert_eq!(
            kinds(&run("src/queue.ts", base, &head)),
            [RuleChangeKind::GuardRemoved]
        );
        let base = "impl Ord for A {\n    fn cmp(&self, o: &Self) -> Ordering {\n        if self.x > 1 {\n            return Ordering::Less;\n        }\n        Ordering::Equal\n    }\n}\nimpl Ord for B {\n    fn cmp(&self, o: &Self) -> Ordering {\n        if self.y > 1 {\n            return Ordering::Less;\n        }\n        Ordering::Equal\n    }\n}\n";
        let head = base.replacen("self.y > 1", "self.y >= 1", 1);
        let c = run("src/ord.rs", base, &head);
        assert_eq!(kinds(&c), [RuleChangeKind::BoundaryChanged]);
        assert_eq!(c[0].line, 11);
    }

    #[test]
    fn a_check_deleted_outright_is_found_from_where_it_was() {
        let base =
            "def ttl(maxsize):\n    if maxsize is None:\n        return 0\n    return maxsize\n";
        let head = base.replace("    if maxsize is None:\n        return 0\n", "");
        let f = FileVersions {
            path: "shop/ttl.py".into(),
            base: Some(base.into()),
            head: Some(head.clone()),
        };
        // Only a removal: no line that is still there changed.
        let changed = ChangedLines {
            removed_at: [("shop/ttl.py".to_owned(), [1, 2].into())].into(),
            ..Default::default()
        };
        let c = rule_changes(std::slice::from_ref(&f), &changed);
        assert_eq!(kinds(&c), [RuleChangeKind::GuardRemoved], "{c:?}");
    }

    #[test]
    fn a_removed_one_line_guard_is_found() {
        let base = "export function size(xs: number[] | null): number {\n  if (xs === null) return 0;\n  return xs.length;\n}\n";
        let head = base.replace("  if (xs === null) return 0;\n", "");
        assert_eq!(
            kinds(&run("src/size.ts", base, &head)),
            [RuleChangeKind::GuardRemoved]
        );
    }

    #[test]
    fn a_removed_check_and_a_removed_effect_are_found() {
        let head = BASE.replace(
            "    if order.total <= 0:\n        raise ValueError(\"empty order\")\n",
            "",
        );
        let c = run("shop/pricing.py", BASE, &head);
        assert_eq!(kinds(&c), [RuleChangeKind::GuardRemoved], "{c:?}");
        assert_eq!(c[0].reverted.as_deref(), Some(BASE));
        let head = BASE.replace("    audit_log(order, rate)\n", "");
        let c = run("shop/pricing.py", BASE, &head);
        assert_eq!(kinds(&c), [RuleChangeKind::EffectRemoved], "{c:?}");
        assert_eq!(c[0].reverted.as_deref(), Some(BASE));
    }

    #[test]
    fn an_effect_moved_into_a_new_helper_is_marked_as_moved() {
        // Saleor: the save moved into a helper that writes only on a change.
        let base = "def sync_staff(user, is_staff):\n    if user.is_staff != is_staff:\n        user.is_staff = is_staff\n        user.save(update_fields=[\"is_staff\"])\n    return user\n";
        let head = "def sync_staff(user, is_staff):\n    if update_is_staff(user, is_staff):\n        pass\n    return user\n\n\ndef update_is_staff(user, is_staff):\n    user.is_staff = is_staff\n    return User.objects.filter(pk=user.pk).exclude(is_staff=is_staff).update(is_staff=is_staff)\n";
        let c = run("accounts/staff.py", base, head);
        let effect = c
            .iter()
            .find(|c| c.kind == RuleChangeKind::EffectRemoved)
            .unwrap_or_else(|| panic!("{c:?}"));
        assert_eq!(effect.moved_to.as_deref(), Some("update_is_staff"));

        // A new helper that writes something else does not count.
        let head = "def sync_staff(user, is_staff):\n    if user.is_staff != is_staff:\n        user.is_staff = is_staff\n        notify_admins()\n    return user\n\n\ndef notify_admins():\n    mailer.send(\"admins\", \"changed\")\n";
        let c = run("accounts/staff.py", base, head);
        let effect = c
            .iter()
            .find(|c| c.kind == RuleChangeKind::EffectRemoved)
            .unwrap_or_else(|| panic!("{c:?}"));
        assert_eq!(effect.moved_to, None);
    }

    #[test]
    fn defaults_and_errors_are_found_in_other_languages() {
        let base = "public class Orders {\n    public void ship(Order o) {\n        if (o.isPaid() == false) {\n            throw new IllegalStateException(\"unpaid\");\n        }\n        o.setStatus(\"shipped\");\n        repository.save(o);\n    }\n}\n";
        let head = base.replace("\"shipped\"", "\"pending\"");
        assert_eq!(
            kinds(&run("src/main/java/Orders.java", base, &head)),
            [RuleChangeKind::ValueChanged]
        );
        let head = base.replace("IllegalStateException", "IllegalArgumentException");
        assert_eq!(
            kinds(&run("src/main/java/Orders.java", base, &head)),
            [RuleChangeKind::ErrorChanged]
        );
        let head = BASE.replace("tier=\"silver\"", "tier=\"gold\"");
        assert_eq!(
            kinds(&run("shop/pricing.py", BASE, &head)),
            [RuleChangeKind::DefaultChanged]
        );
    }

    #[test]
    fn error_messages_translations_and_qualified_names_are_not_rule_changes() {
        let base = "<?php\nclass A {\n    public function run($x)\n    {\n        if (!$x) {\n            throw new \\Magento\\Framework\\Exception\\LocalizedException(__('Bad value'));\n        }\n        return __('Saved %1', $x);\n    }\n}\n";
        let head = base
            .replace(
                "\\Magento\\Framework\\Exception\\LocalizedException",
                "LocalizedException",
            )
            .replace("Bad value", "Invalid value")
            .replace("Saved %1", "Stored %1");
        let c = run("app/code/A.php", base, &head);
        assert!(c.is_empty(), "{c:?}");
    }

    #[test]
    fn messages_renames_new_code_and_tests_are_not_rule_changes() {
        let base =
            "def notify(user):\n    logger.info(\"sending mail\")\n    return send_mail(user)\n";
        let head = base.replace("sending mail", "sending email");
        assert!(run("shop/mail.py", base, &head).is_empty());
        let head =
            format!("{BASE}\ndef extra(x):\n    if x > 1:\n        return 2\n    return 3\n");
        assert!(run("shop/pricing.py", BASE, &head).is_empty());
        let head = BASE.replace("0.15", "0.20");
        assert!(run("tests/test_pricing.py", BASE, &head).is_empty());
    }
}
