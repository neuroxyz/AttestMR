//! Two kinds of mistakes reviews miss and tests rarely cover, found on the
//! changed lines without a model:
//! - **missing values:** a removed check for null, `None`, `nil` or
//!   `undefined`, and a lookup that may find nothing used straight away
//!   (`.get(k).attr`, `re.match(...).group`, `.first().x`,
//!   `arr.find(...).x`, `findFirst().get()`, `FirstOrDefault().X`);
//! - **missing authorization:** a new function that takes the acting user
//!   and changes data without ever looking at the user, and a new route
//!   handler without the auth decorator its neighbours in the file have.
//!
//! Leads, handed to the reviewers to prove with a failing test.

use std::collections::BTreeSet;
use std::sync::LazyLock;

use regex::Regex;
use serde::{Deserialize, Serialize};

use crate::blindspots::{batch_or_dev_path, ext, is_source, is_test_path};
use crate::cheating::FileVersions;
use crate::diff::ChangedLines;
use crate::rules::{function_spans, RuleChange, RuleChangeKind};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SafetyLeadKind {
    /// A check for a missing value was removed.
    NullGuardRemoved,
    /// A lookup that may find nothing is used without a check.
    MaybeMissing,
    /// A new function takes the acting user and never looks at it.
    ActorUnused,
    /// A new route handler lacks the auth its neighbours have.
    HandlerWithoutAuth,
}

impl SafetyLeadKind {
    pub fn describe(self) -> &'static str {
        match self {
            SafetyLeadKind::NullGuardRemoved => "null check removed",
            SafetyLeadKind::MaybeMissing => "value may be missing",
            SafetyLeadKind::ActorUnused => "user never checked",
            SafetyLeadKind::HandlerWithoutAuth => "handler without auth",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SafetyLead {
    pub file: String,
    pub line: u32,
    pub kind: SafetyLeadKind,
    pub evidence: String,
}

static NULLISH: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(r"\bNone\b|\bnull\b|\bnil\b|\bundefined\b|is_none\(\)|is_null\(|isNull\(|\bnot\s+[\w.]+\s*:|\(\s*![\w.$#]+\s*\)").ok()
});

/// Per file extension: expressions that may yield nothing, dereferenced
/// directly.
static MAYBE_MISSING: LazyLock<Vec<(&'static [&'static str], Regex)>> = LazyLock::new(|| {
    let table: &[(&[&str], &str)] = &[
        (
            &["py"],
            r"\.get\([^(),]*\)\.[A-Za-z_]|\bre\.(?:match|search|fullmatch)\(.*?\)\.group\(|\.first\(\)\.[A-Za-z_]|\.one_or_none\(\)\.[A-Za-z_]",
        ),
        (
            &["js", "jsx", "mjs", "cjs", "ts", "tsx", "mts", "cts"],
            r"\.find\([^;]*?\)\.[A-Za-z_$]|\bquerySelector\([^)]*\)\.[A-Za-z_]|getElementById\([^)]*\)\.[A-Za-z_]|\.match\([^)]*\)\[",
        ),
        (
            &["java", "kt", "scala"],
            r"(?:findFirst|findAny)\(\)\.get\(\)|findById\([^)]*\)\.get\(\)|\.orElse\(null\)\.[A-Za-z_]",
        ),
        (
            &["cs"],
            r"(?:FirstOrDefault|SingleOrDefault|LastOrDefault|Find)\([^)]*\)\.[A-Z]",
        ),
        (
            &["php"],
            r"->first\(\)->|->find\([^)]*\)->|->findOneBy\([^)]*\)->",
        ),
        (&["rb"], r"\.find_by\([^)]*\)\.[a-z_]|\.first\.[a-z_]"),
    ];
    table
        .iter()
        .filter_map(|(exts, p)| Regex::new(p).ok().map(|r| (*exts, r)))
        .collect()
});

/// Per file extension: a lookup that may find nothing, stored in a
/// variable (captured as `v`).
static STORED_LOOKUP: LazyLock<Vec<(&'static [&'static str], Regex)>> = LazyLock::new(|| {
    let table: &[(&[&str], &str)] = &[
        (
            &["py"],
            r"^\s*(?P<v>[a-z_]\w*)\s*=\s*(?:[\w.\[\]]+\.get\([^(),]*\)|re\.(?:match|search|fullmatch)\(.*\)|.*\.first\(\)|.*\.one_or_none\(\))\s*$",
        ),
        (
            &["js", "jsx", "mjs", "cjs", "ts", "tsx", "mts", "cts"],
            r"^\s*(?:const|let|var)\s+(?P<v>[A-Za-z_$][\w$]*)\s*(?::[^=]+)?=\s*.*(?:\.find\(.*\)|querySelector\([^)]*\)|getElementById\([^)]*\)|\.get\([^(),]*\))\s*;?\s*$",
        ),
        (
            &["java", "kt"],
            r"^\s*(?:final\s+)?(?:[\w<>\[\],.?]+\s+|va[lr]\s+)(?P<v>[a-z_]\w*)\s*(?::[^=]+)?=\s*.*\.orElse\(null\)\s*;?\s*$",
        ),
        (
            &["cs"],
            r"^\s*(?:var|[\w<>?]+)\s+(?P<v>[a-z_]\w*)\s*=\s*.*(?:FirstOrDefault|SingleOrDefault|LastOrDefault)\([^;]*\)\s*;\s*$",
        ),
        (
            &["php"],
            r"^\s*\$(?P<v>\w+)\s*=\s*.*->(?:first|find|findOneBy)\([^;]*\)\s*;\s*$",
        ),
    ];
    table
        .iter()
        .filter_map(|(exts, p)| Regex::new(p).ok().map(|r| (*exts, r)))
        .collect()
});

/// A use of `v` that fails when it is missing, or a check that guards it,
/// in the lines after a stored lookup. None: neither, keep looking.
fn after_lookup(line: &str, v: &str, php: bool) -> Option<bool> {
    let var = if php { format!("${v}") } else { v.to_owned() };
    let esc = regex::escape(&var);
    let checked = Regex::new(&format!(
        r"(?:\bif\b|\bunless\b|\bassert\b|\bguard\b|\?\?|&&|\|\||!\s*{esc}\b|{esc}\s*(?:is|==|===|!=|!==)\s|\b(?:isset|empty|is_null)\s*\(\s*{esc}|{esc}\s*\?\.|{esc}\s*\?\?|{esc}\s*\?->|raise\b|throw\b|return\s+{esc}\s*(?:;|\)|$))"
    ))
    .ok()?;
    let mentions = Regex::new(&format!(r"(?:^|[^\w$]){esc}\b")).ok()?;
    if !mentions.is_match(line) {
        return None;
    }
    if checked.is_match(line) {
        return Some(false);
    }
    let deref = Regex::new(&format!(
        r"(?:^|[^\w$]){esc}\s*(?:\.\s*[A-Za-z_]|->\s*\w|\[)"
    ))
    .ok()?;
    Some(deref.is_match(line))
}

static ACTOR: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(r"^_?(?:user|current_?user|acting_?user|requesting_?user|actor|principal|requester|caller|viewer|user_?is_?admin|is_?admin|isAdmin|currentUser|actingUser|requestingUser|userIsAdmin|auth_?user|authUser)$").ok()
});

/// Calls or statements that change data.
static MUTATES: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(r"(?i)\b(?:delete|remove|pop|drop|destroy|update|save|insert|set|put|write|grant|revoke|transfer|charge|refund|ban|disable|enable|approve|reject|assign|purge|truncate)\w*\s*[(!]|\bdel\s+\w|\.(?:delete|remove|pop|clear)\b").ok()
});

static ROUTE: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(r"@(?:app|router|bp|blueprint|api)\.(?:get|post|put|patch|delete|route)\b|@(?:Get|Post|Put|Patch|Delete|Request)Mapping\b|\[Http(?:Get|Post|Put|Patch|Delete)|@api_view\b|@action\b|#\[(?:get|post|put|patch|delete)\(").ok()
});

static AUTH: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(r"login_required|permission_required|permission_classes|IsAuthenticated|IsAdmin|staff_member_required|user_passes_test|PreAuthorize|PostAuthorize|Secured|RolesAllowed|\[Authorize|requires?_auth|auth_required|jwt_required|token_required|admin_required|roles_required|Depends\(\s*(?:get_)?current_user|Security\(|@UseGuards|middleware\(\s*['\x22]auth").ok()
});

/// Parameter names of a signature that may span lines, split at top-level
/// commas so `user: {isAdmin: boolean}` stays one parameter.
fn parameter_names(sig: &str) -> Vec<String> {
    let Some(open) = sig.find('(') else {
        return Vec::new();
    };
    let mut depth = 0i32;
    let mut cur = String::new();
    let mut parts = Vec::new();
    for ch in sig[open + 1..].chars() {
        match ch {
            '(' | '[' | '{' | '<' => {
                depth += 1;
                cur.push(ch);
            }
            ')' if depth == 0 => {
                parts.push(std::mem::take(&mut cur));
                break;
            }
            ')' | ']' | '}' | '>' => {
                depth -= 1;
                cur.push(ch);
            }
            ',' if depth == 0 => parts.push(std::mem::take(&mut cur)),
            _ => cur.push(ch),
        }
    }
    parts
        .iter()
        .filter_map(|p| {
            let p = p.trim().trim_start_matches(['&', '*', '$']);
            let p = p.trim_start_matches("mut ").trim_start_matches("final ");
            let p = p.split('=').next()?.trim();
            // `name: Type` (Python, TypeScript, Rust, Kotlin) or `Type name`.
            let name = if p.contains(':') {
                p.split(':').next()?.trim()
            } else {
                p.split_whitespace().last()?
            };
            let name = name.trim_start_matches('$').trim_end_matches('?');
            (!name.is_empty() && name.chars().all(|c| c.is_alphanumeric() || c == '_'))
                .then(|| name.to_owned())
        })
        .collect()
}

/// Decorator and annotation lines just above line index `at`.
fn decorators<'a>(lines: &[&'a str], at: usize) -> Vec<&'a str> {
    let mut out = Vec::new();
    let mut i = at;
    while i > 0 {
        i -= 1;
        let t = lines[i].trim();
        if t.starts_with('@') || t.starts_with('[') || t.starts_with("#[") {
            out.push(t);
        } else if t.is_empty() || t.starts_with("//") || t.starts_with("///") {
            continue;
        } else {
            break;
        }
    }
    out
}

/// The condition of a removed check, without the body that followed it.
fn condition(block: &str) -> &str {
    let end = [" return", " throw", " raise", "{", ": "]
        .iter()
        .filter_map(|m| block.find(m))
        .min()
        .unwrap_or(block.len());
    &block[..end]
}

static NULL_SUBJECT: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(
        r"([\w.$>-]+?)\s*(?:!==?|===?|\bis\s+not\b|\bis\b)\s*(?:null|None|nil|undefined)\b|\b(?:null|None|nil|undefined)\s*(?:!==?|===?)\s*([\w.$>-]+)|!\s*([\w.$>-]+)|\bnot\s+([\w.]+)|\b(?:isNull|is_null|isset|empty)\(\s*([\w.$>-]+)",
    )
    .ok()
});

/// The values a removed condition checked for missing: `other.id` in
/// `other.id != null`, `$path` in `!$path`, by their last name, lowercased.
fn null_subjects(cond: &str) -> BTreeSet<String> {
    let Some(re) = NULL_SUBJECT.as_ref() else {
        return BTreeSet::new();
    };
    re.captures_iter(cond)
        .filter_map(|c| (1..=5).find_map(|i| c.get(i)))
        .map(|m| {
            let s = m.as_str();
            let last = s.rsplit(['.', '>']).next().unwrap_or(s);
            last.trim_start_matches(['$', '-']).to_ascii_lowercase()
        })
        .filter(|s| s.len() > 1 && !matches!(s.as_str(), "null" | "none" | "nil" | "this" | "self"))
        .collect()
}

/// Whether the change checks the same value for missing in the same
/// function, on a line it added or edited: a condition rewritten
/// (`getId() != null`) or narrowed (`!$path || $path === '/'` to `!$path`)
/// is not a removed check. An older check elsewhere in the function, left
/// as it was, guards another path and does not count.
fn still_checked(
    files: &[FileVersions],
    changed: &ChangedLines,
    c: &RuleChange,
    nullish: &Regex,
) -> bool {
    let subjects = null_subjects(condition(&c.before));
    if subjects.is_empty() {
        return false;
    }
    let (Some(head), Some(touched)) = (
        files
            .iter()
            .find(|f| f.path == c.file)
            .and_then(|f| f.head.as_deref()),
        changed.files.get(&c.file),
    ) else {
        return false;
    };
    let lines: Vec<&str> = head.lines().collect();
    function_spans(&c.file, head)
        .iter()
        .filter(|(name, _, _)| *name == c.function)
        .flat_map(|&(_, start, end)| start..=end)
        .filter(|n| touched.contains(n))
        .filter_map(|n| lines.get(n.saturating_sub(1) as usize))
        .filter(|l| nullish.is_match(l))
        .any(|l| {
            let l = l.to_ascii_lowercase();
            subjects.iter().any(|s| l.contains(s.as_str()))
        })
}

pub fn safety_leads(
    files: &[FileVersions],
    changed: &ChangedLines,
    rule_changes: &[RuleChange],
) -> Vec<SafetyLead> {
    let mut out: Vec<SafetyLead> = Vec::new();
    if let Some(nullish) = NULLISH.as_ref() {
        for c in rule_changes.iter().filter(|c| {
            // A removed check, or a removed condition whose branch went with it.
            let removed = c.kind == RuleChangeKind::GuardRemoved
                || (c.kind == RuleChangeKind::ConditionChanged && c.after.is_empty());
            removed
                && nullish.is_match(condition(&c.before))
                && !still_checked(files, changed, c, nullish)
        }) {
            out.push(SafetyLead {
                file: c.file.clone(),
                line: c.line,
                kind: SafetyLeadKind::NullGuardRemoved,
                evidence: c.before.chars().take(160).collect(),
            });
        }
    }
    for f in files {
        let (Some(head), Some(touched)) = (&f.head, changed.files.get(&f.path)) else {
            continue;
        };
        if !is_source(&f.path) || is_test_path(&f.path) || batch_or_dev_path(&f.path) {
            continue;
        }
        let e = ext(&f.path);
        let lines: Vec<&str> = head.lines().collect();
        for (_, re) in MAYBE_MISSING.iter().filter(|(x, _)| x.contains(&e)) {
            for &n in touched {
                let Some(line) = lines.get(n as usize - 1) else {
                    continue;
                };
                let t = line.trim();
                if t.starts_with("//") || t.starts_with('#') || t.starts_with('*') {
                    continue;
                }
                if re.is_match(line) {
                    out.push(SafetyLead {
                        file: f.path.clone(),
                        line: n,
                        kind: SafetyLeadKind::MaybeMissing,
                        evidence: t.chars().take(160).collect(),
                    });
                }
            }
        }
        // A lookup stored in a variable, then used within a few lines with
        // no check on the variable in between.
        for (_, re) in STORED_LOOKUP.iter().filter(|(x, _)| x.contains(&e)) {
            for &n in touched {
                let Some(c) = lines.get(n as usize - 1).and_then(|l| re.captures(l)) else {
                    continue;
                };
                let v = &c["v"];
                for (k, next) in lines.iter().enumerate().skip(n as usize).take(8) {
                    match after_lookup(next, v, e == "php") {
                        Some(true) => {
                            out.push(SafetyLead {
                                file: f.path.clone(),
                                line: k as u32 + 1,
                                kind: SafetyLeadKind::MaybeMissing,
                                evidence: format!(
                                    "{} (`{v}` may be missing: line {n})",
                                    next.trim().chars().take(140).collect::<String>()
                                ),
                            });
                            break;
                        }
                        Some(false) => break,
                        None => {}
                    }
                }
            }
        }
        let before: BTreeSet<String> = f
            .base
            .as_deref()
            .map(|b| {
                function_spans(&f.path, b)
                    .into_iter()
                    .map(|(n, _, _)| n)
                    .collect()
            })
            .unwrap_or_default();
        let spans = function_spans(&f.path, head);
        let mut handlers = 0usize;
        let mut guarded = 0usize;
        let mut new_unguarded: Vec<(String, u32)> = Vec::new();
        for (name, s, e2) in &spans {
            let at = *s as usize - 1;
            let deco = decorators(&lines, at);
            let is_route = ROUTE
                .as_ref()
                .is_some_and(|r| deco.iter().any(|d| r.is_match(d)));
            let has_auth = AUTH.as_ref().is_some_and(|r| {
                deco.iter().any(|d| r.is_match(d))
                    || lines[at..(*e2 as usize).min(lines.len()).min(at + 4)]
                        .iter()
                        .any(|l| r.is_match(l))
            });
            let new = !before.contains(name) && touched.contains(s);
            if is_route {
                handlers += 1;
                if has_auth {
                    guarded += 1;
                } else if new {
                    new_unguarded.push((name.clone(), *s));
                }
            }
            if !new {
                continue;
            }
            // The signature may run over several lines.
            let sig: String = lines[at..(at + 8).min(lines.len())].join(" ");
            let whole: String = lines[at..(*e2 as usize).min(lines.len())].join("\n");
            let body: String =
                lines[(at + 1).min(lines.len())..(*e2 as usize).min(lines.len())].join("\n");
            let Some(actor_re) = ACTOR.as_ref() else {
                continue;
            };
            for p in parameter_names(&sig)
                .iter()
                .filter(|p| actor_re.is_match(p))
            {
                // Named once: in the signature, and nowhere in the body.
                let used = Regex::new(&format!(r"\b{}\b", regex::escape(p)))
                    .is_ok_and(|r| r.find_iter(&whole).count() > 1);
                let mutates = MUTATES.as_ref().is_some_and(|m| m.is_match(&body));
                if !used && mutates {
                    out.push(SafetyLead {
                        file: f.path.clone(),
                        line: *s,
                        kind: SafetyLeadKind::ActorUnused,
                        evidence: format!("{name} takes `{p}` and never checks it"),
                    });
                    break;
                }
            }
        }
        // Only where most other handlers in the file check access.
        let others = handlers - new_unguarded.len();
        if others >= 2 && guarded * 3 >= others * 2 {
            for (name, s) in new_unguarded {
                out.push(SafetyLead {
                    file: f.path.clone(),
                    line: s,
                    kind: SafetyLeadKind::HandlerWithoutAuth,
                    evidence: format!("{name}: {guarded} of the file's other {others} handlers require authentication"),
                });
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(path: &str, base: Option<&str>, head: &str) -> Vec<SafetyLeadKind> {
        let f = FileVersions {
            path: path.into(),
            base: base.map(Into::into),
            head: Some(head.into()),
        };
        let changed = ChangedLines {
            files: [(path.to_owned(), (1..=head.lines().count() as u32).collect())].into(),
            ..Default::default()
        };
        let rules = crate::rules::rule_changes(std::slice::from_ref(&f), &changed);
        safety_leads(&[f], &changed, &rules)
            .into_iter()
            .map(|l| l.kind)
            .collect()
    }

    #[test]
    fn a_removed_null_check_is_a_lead() {
        let base =
            "def name_of(user):\n    if user is None:\n        return \"\"\n    return user.name\n";
        let head = base.replace("    if user is None:\n        return \"\"\n", "");
        assert_eq!(
            run("shop/users.py", Some(base), &head),
            [SafetyLeadKind::NullGuardRemoved]
        );
    }

    #[test]
    fn a_null_check_rewritten_or_narrowed_is_not_a_lead() {
        // Broadleaf: the same check through the getter.
        let base = "class Sku {\n    public boolean equals(Object o) {\n        Sku other = (Sku) o;\n        if (id != null && other.id != null) {\n            return id.equals(other.id);\n        }\n        return false;\n    }\n}\n";
        let head = base.replace(
            "        if (id != null && other.id != null) {\n            return id.equals(other.id);",
            "        Long otherId = other.getId();\n        if (getId() != null && otherId != null) {\n            return getId().equals(otherId);",
        );
        assert!(run("core/Sku.java", Some(base), &head).is_empty());
        // Magento: a condition narrowed to the null check alone.
        let base = "<?php\nclass S3 {\n    public function isDirectory($path): bool\n    {\n        $path = $this->normalize($path);\n        if (!$path || $path === '/') {\n            return true;\n        }\n        return $this->has($path);\n    }\n}\n";
        let head = base.replace("if (!$path || $path === '/') {", "if (!$path) {");
        assert!(run("Driver/S3.php", Some(base), &head).is_empty());
        // itsdangerous: an older check of the same value on another path,
        // left unchanged, does not stand in for the removed one.
        let base = "def unsign(value, ts, sig_error):\n    if sig_error is not None:\n        if ts is not None:\n            log(ts)\n        raise BadSignature()\n    if ts is None:\n        raise BadSignature('malformed')\n    return age(ts)\n";
        let head = base.replace(
            "    if ts is None:\n        raise BadSignature('malformed')\n",
            "",
        );
        let f = FileVersions {
            path: "sig/timed.py".into(),
            base: Some(base.into()),
            head: Some(head.clone()),
        };
        let changed = crate::diff::ChangedLines {
            files: [("sig/timed.py".to_owned(), [5, 6].into())].into(),
            ..Default::default()
        };
        let rules = crate::rules::rule_changes(std::slice::from_ref(&f), &changed);
        assert_eq!(
            safety_leads(&[f], &changed, &rules)
                .into_iter()
                .map(|l| l.kind)
                .collect::<Vec<_>>(),
            [SafetyLeadKind::NullGuardRemoved],
            "{rules:?}"
        );
        // A check of another value does not stand in for the removed one.
        let base = "def ship(order, user):\n    if user is None:\n        return\n    if order is None:\n        return\n    order.send(user.address)\n";
        let head = base.replace("    if user is None:\n        return\n", "");
        assert_eq!(
            run("shop/ship.py", Some(base), &head),
            [SafetyLeadKind::NullGuardRemoved]
        );
    }

    #[test]
    fn lookups_that_may_find_nothing_used_directly_are_leads() {
        for (path, line) in [
            ("shop/a.py", "    return settings.get(\"tax\").rate\n"),
            (
                "shop/a.py",
                "    return re.match(r\"(\\d+)\", s).group(1)\n",
            ),
            (
                "shop/a.py",
                "    return Order.objects.filter(id=i).first().total\n",
            ),
            (
                "src/a.ts",
                "  return items.find((i) => i.id === id).price;\n",
            ),
            (
                "src/main/java/A.java",
                "    return repo.findById(id).get();\n",
            ),
            (
                "src/A.cs",
                "        return orders.FirstOrDefault(o => o.Id == id).Total;\n",
            ),
            (
                "app/A.php",
                "        return $this->orders->first()->total;\n",
            ),
        ] {
            let head = format!("def f(x):\n{line}");
            assert_eq!(
                run(path, None, &head),
                [SafetyLeadKind::MaybeMissing],
                "{path}: {line}"
            );
        }
        assert!(run(
            "src/a.ts",
            None,
            "function f() {\n  return items.find((i) => i.id === id)?.price;\n}\n"
        )
        .is_empty());
        assert!(run(
            "shop/a.py",
            None,
            "def f(d):\n    return d.get(\"k\", {}).get(\"x\")\n"
        )
        .is_empty());
    }

    #[test]
    fn a_stored_lookup_used_without_a_check_is_a_lead() {
        let stored = [
            ("shop/a.py", "def f(d):\n    tax = d.get(\"tax\")\n    return tax.rate\n"),
            ("src/a.ts", "function f(items, id) {\n  const item = items.find((i) => i.id === id);\n  return item.price;\n}\n"),
            ("src/main/java/A.java", "class A {\n  int f() {\n    Order o = repo.findById(id).orElse(null);\n    return o.getTotal();\n  }\n}\n"),
            ("app/A.php", "<?php\nfunction f($q) {\n    $order = $q->first();\n    return $order->total;\n}\n"),
        ];
        for (path, src) in stored {
            assert_eq!(
                run(path, None, src),
                [SafetyLeadKind::MaybeMissing],
                "{path}"
            );
        }
        // Checked before use.
        assert!(run("shop/a.py", None, "def f(d):\n    tax = d.get(\"tax\")\n    if tax is None:\n        return 0\n    return tax.rate\n").is_empty());
        assert!(run("src/a.ts", None, "function f(items, id) {\n  const item = items.find((i) => i.id === id);\n  if (!item) return 0;\n  return item.price;\n}\n").is_empty());
        assert!(run(
            "app/A.php",
            None,
            "<?php\nfunction f($q) {\n    $order = $q->first();\n    return $order?->total;\n}\n"
        )
        .is_empty());
        assert!(run(
            "shop/a.py",
            None,
            "def f(d):\n    tax = d.get(\"tax\")\n    return tax or 0\n"
        )
        .is_empty());
    }

    #[test]
    fn a_new_function_that_never_checks_the_acting_user_is_a_lead() {
        let head = "def delete_record(user, records, record_id):\n    \"\"\"Only administrators may delete records.\"\"\"\n    records.pop(record_id, None)\n    return True\n";
        assert_eq!(
            run("shop/records.py", Some(""), head),
            [SafetyLeadKind::ActorUnused]
        );
        let ts = "export function deleteRecord(user: {isAdmin: boolean}, records: Map<string, unknown>, id: string): boolean {\n\treturn records.delete(id);\n}\n";
        assert_eq!(
            run("src/records.ts", Some(""), ts),
            [SafetyLeadKind::ActorUnused]
        );
        let rs = "pub fn delete_record(_user_is_admin: bool, records: &mut HashMap<u64, String>, id: u64) -> bool {\n    records.remove(&id).is_some()\n}\n";
        assert_eq!(
            run("src/records.rs", Some(""), rs),
            [SafetyLeadKind::ActorUnused]
        );
        let checked = "def delete_record(user, records, record_id):\n    if not user.is_admin:\n        raise PermissionError()\n    records.pop(record_id, None)\n";
        assert!(run("shop/records.py", Some(""), checked).is_empty());
        let reads = "def visible(user, records):\n    return list(records)\n";
        assert!(run("shop/records.py", Some(""), reads).is_empty());
    }

    #[test]
    fn a_new_handler_without_the_auth_its_neighbours_have_is_a_lead() {
        let base = "@app.get(\"/a\")\n@login_required\ndef a():\n    return 1\n\n@app.get(\"/b\")\n@login_required\ndef b():\n    return 2\n";
        let head = format!("{base}\n@app.post(\"/c\")\ndef c():\n    return 3\n");
        assert_eq!(
            run("shop/views.py", Some(base), &head),
            [SafetyLeadKind::HandlerWithoutAuth]
        );
        let open = base.replace("@login_required\n", "");
        let head = format!("{open}\n@app.post(\"/c\")\ndef c():\n    return 3\n");
        assert!(run("shop/views.py", Some(&open), &head).is_empty());
    }
}
