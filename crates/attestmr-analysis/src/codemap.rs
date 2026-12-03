//! A map of what a change touches in the existing codebase: for each changed
//! function, who calls it (up to three levels), which entry points (routes,
//! controllers, jobs, commands) lead to it, which tests reach it, and what it
//! calls in turn.
//!
//! It answers the questions a diff cannot: what else depends on this rule,
//! and would any test notice if it broke. It reads only the files that name
//! the changed functions, found with `git grep`, so its cost follows the
//! change, not the repository.
//!
//! The same map packs the reviewers' context: the changed code first, then
//! the impact, the call sites and the contracts of what the code calls, each
//! within its share of the budget, with a note of what did not fit.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::path::Path;
use std::sync::LazyLock;

use regex::Regex;
use serde::{Deserialize, Serialize};

use crate::blindspots::{batch_or_dev_path, is_source, is_test_path};
use crate::diff::ChangedLines;
use crate::rules::function_spans;

/// Callers followed this many levels up.
const DEPTH: usize = 3;
/// Callers' names looked up per level above the first; beyond this the map
/// says it stopped.
const NAMES_PER_LEVEL: usize = 20;
/// Bytes read per level.
const READ_BYTES: usize = 48 << 20;
/// A name in more files than this is too common to trace.
const WIDE: usize = 400;
/// Callers' callers are not followed once the map has taken this long.
const BUDGET: std::time::Duration = std::time::Duration::from_secs(8);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CallSite {
    pub file: String,
    pub line: u32,
    pub text: String,
    /// The function the call is in, when it is in one.
    pub caller: Option<String>,
    pub test: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Impact {
    pub symbol: String,
    pub file: String,
    pub line: u32,
    /// Existed before the change.
    pub existing: bool,
    /// Direct calls, production code first.
    pub call_sites: Vec<CallSite>,
    /// `caller <- caller's caller <- ...` up to an entry point or the depth.
    pub chains: Vec<Vec<String>>,
    /// Routes, controllers, jobs and commands that reach the symbol.
    pub entry_points: Vec<String>,
    /// Tests that call it directly or through its callers.
    pub tests: Vec<String>,
    /// Signatures of what the changed code calls in this repository.
    pub calls: Vec<String>,
    /// Defined in several files (`getData`, `getStatus`): calls by name
    /// cannot be told apart, so callers, entry points and tests are not
    /// traced and the map does not claim any.
    #[serde(default)]
    pub ambiguous: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CodeMap {
    pub impacts: Vec<Impact>,
    /// Set when the search stopped early (very common names, huge fan-out).
    #[serde(default)]
    pub truncated: bool,
}

impl CodeMap {
    /// Existing functions changed here that no test reaches.
    pub fn untested(&self) -> Vec<&Impact> {
        self.impacts
            .iter()
            .filter(|i| i.existing && !i.ambiguous && i.tests.is_empty())
            .collect()
    }
}

static ENTRY_MARK: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(concat!(
        r"@(?:app|router|bp|blueprint|api|route)\.(?:get|post|put|patch|delete|route|websocket)\b",
        r"|@(?:Get|Post|Put|Patch|Delete|Request)Mapping\b|@(?:GET|POST|PUT|PATCH|DELETE|Path)\b",
        r"|@(?:shared_task|task|periodic_task|Scheduled|KafkaListener|RabbitListener|JmsListener|EventListener|receiver)\b",
        r"|@app\.task\b|@celery\.task\b|@click\.command\b|@(?:Http(?:Get|Post|Put|Delete|Patch))\b|\[Http(?:Get|Post|Put|Delete|Patch)",
        r"|#\[(?:get|post|put|patch|delete)\(|@(?:Query|Mutation|Resolver|ResolveField|MessagePattern|EventPattern|Cron)\b",
    ))
    .ok()
});

/// Folder or file names whose functions are entry points by convention.
fn entry_by_path(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    let name = lower.rsplit('/').next().unwrap_or(&lower);
    lower.contains("/controller/")
        || lower.contains("/controllers/")
        || name.ends_with("controller.php")
        || name.ends_with("controller.java")
        || name.ends_with("controller.kt")
        || name.ends_with("controller.cs")
        || name.ends_with("controller.ts")
        || name == "views.py"
        || lower.contains("/views/")
        || lower.contains("/handlers/")
        || lower.contains("/management/commands/")
        || lower.contains("/console/command/")
        || lower.contains("/resolvers/")
        || lower.contains("/mutations/")
        || name == "tasks.py"
        || name.ends_with("_job.rb")
        || lower.contains("/jobs/")
        || lower.contains("/consumers/")
        || lower.contains("/cron/")
        || lower.contains("/routes/")
}

fn is_entry(path: &str, lines: &[&str], def_line: u32) -> bool {
    if entry_by_path(path) {
        return true;
    }
    let Some(re) = ENTRY_MARK.as_ref() else {
        return false;
    };
    let at = def_line as usize - 1;
    lines[at.saturating_sub(6)..=at.min(lines.len().saturating_sub(1))]
        .iter()
        .any(|l| re.is_match(l))
}

/// Calls to `name` on a line: `name(` with a word boundary before it, and not
/// its definition.
fn calls(line: &str, name: &str) -> bool {
    let t = line.trim_start();
    if t.starts_with("def ")
        || t.starts_with("fn ")
        || t.starts_with("func ")
        || t.starts_with("function ")
        || t.starts_with("//")
        || t.starts_with('#')
        || t.starts_with('*')
    {
        return false;
    }
    line.match_indices(name).any(|(p, _)| {
        let before_ok = line[..p]
            .chars()
            .last()
            .is_none_or(|c| !c.is_alphanumeric() && c != '_' && c != '$');
        let rest = &line[p + name.len()..];
        before_ok
            && rest.trim_start().starts_with('(')
            && !rest.starts_with(|c: char| c.is_alphanumeric() || c == '_')
    })
}

/// The innermost function containing `line`.
fn enclosing(spans: &[(String, u32, u32)], line: u32) -> Option<&(String, u32, u32)> {
    spans
        .iter()
        .filter(|(_, s, e)| *s <= line && line <= *e)
        .min_by_key(|(_, s, e)| e - s)
}

struct Found {
    sites: BTreeMap<String, Vec<CallSite>>,
    /// caller name -> (file, its definition line, is entry point)
    callers: BTreeMap<String, (String, u32, bool)>,
    /// How many files define each searched name.
    definers: BTreeMap<String, usize>,
}

impl Found {
    fn ambiguous(&self, name: &str) -> bool {
        self.definers.get(name).copied().unwrap_or(0) > 2
    }
}

/// Call sites of `names` at `rev`, with the functions they are in.
fn find_calls(repo: &Path, rev: &str, names: &[String]) -> Found {
    let mut found = Found {
        sites: BTreeMap::new(),
        callers: BTreeMap::new(),
        definers: BTreeMap::new(),
    };
    if names.is_empty() {
        return found;
    }
    // Names in very many files (`getData`) are not followed: reading them
    // all is slow and calls by such a name cannot be told apart anyway.
    let mut names: Vec<String> = names.to_vec();
    let mut files: BTreeSet<String> = BTreeSet::new();
    let per_name = crate::scope::files_per_name(repo, rev, &names);
    names.retain(|n| {
        let hits: Vec<&String> = per_name
            .get(n)
            .into_iter()
            .flatten()
            .filter(|p| is_source(p))
            .collect();
        if hits.len() > WIDE {
            found.definers.insert(n.clone(), usize::MAX);
            return false;
        }
        files.extend(hits.into_iter().cloned());
        true
    });
    let files: Vec<String> = files.into_iter().collect();
    // One pass per line for all names, instead of one per name.
    let Ok(any) = Regex::new(&format!(
        r"\b(?:{})\b",
        names
            .iter()
            .map(|n| regex::escape(n))
            .collect::<Vec<_>>()
            .join("|")
    )) else {
        return found;
    };
    for (path, src) in crate::scope::read(repo, rev, &files, READ_BYTES) {
        let lines: Vec<&str> = src.lines().collect();
        let mut spans: Option<Vec<(String, u32, u32)>> = None;
        let test = is_test_path(&path);
        let mut defined_here: BTreeSet<String> = BTreeSet::new();
        for (i, line) in lines.iter().enumerate() {
            let on_line: BTreeSet<&str> = any.find_iter(line).map(|m| m.as_str()).collect();
            for name in on_line {
                if crate::blindspots::defines(&path, line, name) {
                    defined_here.insert(name.to_owned());
                    continue;
                }
                if !calls(line, name) {
                    continue;
                }
                // Spans only for files that call a name.
                let spans = spans.get_or_insert_with(|| function_spans(&path, &src));
                let n = i as u32 + 1;
                let caller = enclosing(spans, n).filter(|(c, _, _)| c.as_str() != name);
                if let Some((c, s, _)) = caller {
                    found.callers.entry(c.clone()).or_insert_with(|| {
                        (path.clone(), *s, !test && is_entry(&path, &lines, *s))
                    });
                }
                found
                    .sites
                    .entry(name.to_owned())
                    .or_default()
                    .push(CallSite {
                        file: path.clone(),
                        line: n,
                        text: line.trim().chars().take(200).collect(),
                        caller: caller.map(|(c, _, _)| c.clone()),
                        test,
                    });
            }
        }
        for name in defined_here {
            *found.definers.entry(name).or_default() += 1;
        }
    }
    found
}

/// Names too common to follow: they match unrelated code everywhere.
fn too_common(name: &str) -> bool {
    name.len() < 4
        || matches!(
            name,
            "get"
                | "set"
                | "save"
                | "load"
                | "init"
                | "main"
                | "run"
                | "call"
                | "apply"
                | "update"
                | "create"
                | "delete"
                | "execute"
                | "handle"
                | "process"
                | "render"
                | "build"
                | "__init__"
                | "constructor"
                | "toString"
                | "equals"
                | "hashCode"
                | "invoke"
        )
}

/// The map for the functions a change touches between `base` and `head`.
pub fn build(repo: &Path, base: &str, head: &str, changed: &ChangedLines) -> CodeMap {
    let mut map = CodeMap::default();
    let paths: Vec<String> = changed
        .files
        .keys()
        .filter(|p| is_source(p) && !is_test_path(p) && !batch_or_dev_path(p))
        .cloned()
        .collect();
    let heads = crate::scope::read(repo, head, &paths, 16 << 20);
    let bases: BTreeMap<String, String> = crate::scope::read(repo, base, &paths, 16 << 20)
        .into_iter()
        .collect();
    let mut targets: Vec<(String, String, u32, bool, Vec<String>)> = Vec::new();
    for (path, src) in &heads {
        let Some(touched) = changed.files.get(path) else {
            continue;
        };
        let spans = function_spans(path, src);
        let before: BTreeSet<String> = bases
            .get(path)
            .map(|b| {
                function_spans(path, b)
                    .into_iter()
                    .map(|(n, _, _)| n)
                    .collect()
            })
            .unwrap_or_default();
        let lines: Vec<&str> = src.lines().collect();
        for (name, s, e) in &spans {
            if !touched.iter().any(|l| l >= s && l <= e) {
                continue;
            }
            // Innermost only: a class holding a changed method is not itself the change.
            if spans.iter().any(|(n2, s2, e2)| {
                n2 != name
                    && s2 >= s
                    && e2 <= e
                    && (s2, e2) != (s, e)
                    && touched.iter().any(|l| l >= s2 && l <= e2)
            }) {
                continue;
            }
            let body = lines[(*s as usize - 1)..(*e as usize).min(lines.len())].join("\n");
            let callees: Vec<String> = CALL_NAME
                .as_ref()
                .map(|r| {
                    r.captures_iter(&body)
                        .map(|c| c[1].to_owned())
                        .filter(|c| c != name && !too_common(c))
                        .collect::<BTreeSet<_>>()
                        .into_iter()
                        .collect()
                })
                .unwrap_or_default();
            targets.push((
                name.clone(),
                path.clone(),
                *s,
                before.contains(name),
                callees,
            ));
        }
    }
    let names: Vec<String> = targets
        .iter()
        .map(|t| t.0.clone())
        .filter(|n| !too_common(n))
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    let clock = std::time::Instant::now();
    // Level by level: the callers of the changed names, then theirs.
    let first = find_calls(repo, head, &names);
    tracing::debug!(
        phase = "map level 1",
        names = names.len(),
        ms = clock.elapsed().as_millis() as u64
    );
    let mut levels: Vec<Found> = vec![first];
    let mut seen: BTreeSet<String> = names.iter().cloned().collect();
    for _ in 1..DEPTH {
        if clock.elapsed() > BUDGET {
            map.truncated = true;
            break;
        }
        let Some(last) = levels.last() else { break };
        let mut next: Vec<String> = last
            .callers
            .iter()
            .filter(|(n, (f, _, entry))| {
                !entry && !is_test_path(f) && !too_common(n) && !seen.contains(*n)
            })
            .map(|(n, _)| n.clone())
            .collect();
        if next.is_empty() {
            break;
        }
        if next.len() > NAMES_PER_LEVEL {
            next.truncate(NAMES_PER_LEVEL);
            map.truncated = true;
        }
        seen.extend(next.iter().cloned());
        levels.push(find_calls(repo, head, &next));
        tracing::debug!(
            phase = "map level",
            names = next.len(),
            ms = clock.elapsed().as_millis() as u64
        );
    }
    // Signatures of the repository's own functions the changed code calls.
    let callee_names: Vec<String> = targets
        .iter()
        .flat_map(|t| t.4.iter().cloned())
        .filter(|c| !seen.contains(c))
        .collect::<BTreeSet<_>>()
        .into_iter()
        .take(NAMES_PER_LEVEL)
        .collect();
    let signatures = if clock.elapsed() > BUDGET {
        BTreeMap::new()
    } else {
        signatures_of(repo, head, &callee_names)
    };
    tracing::debug!(
        phase = "map signatures",
        names = callee_names.len(),
        ms = clock.elapsed().as_millis() as u64
    );
    for (name, file, line, existing, callees) in targets {
        let mut impact = Impact {
            symbol: name.clone(),
            file,
            line,
            existing,
            ..Impact::default()
        };
        let mut sites = levels[0].sites.get(&name).cloned().unwrap_or_default();
        sites.sort_by_key(|s| (s.test, s.file.clone(), s.line));
        impact.call_sites = sites;
        impact.ambiguous = levels[0].ambiguous(&name);
        if impact.ambiguous {
            impact.call_sites.truncate(20);
            map.impacts.push(impact);
            continue;
        }
        // Walk up, collecting chains, entry points and tests.
        let mut tests: BTreeSet<String> = BTreeSet::new();
        let mut entries: BTreeSet<String> = BTreeSet::new();
        let mut frontier: Vec<Vec<String>> = vec![vec![name.clone()]];
        for (depth, level) in levels.iter().enumerate() {
            let mut next = Vec::new();
            for chain in &frontier {
                let Some(top) = chain.last() else { continue };
                for site in level.sites.get(top).into_iter().flatten() {
                    let Some(caller) = &site.caller else { continue };
                    if site.test {
                        tests.insert(format!("{}::{caller}", site.file));
                        continue;
                    }
                    if chain.contains(caller) {
                        continue;
                    }
                    let mut c = chain.clone();
                    c.push(caller.clone());
                    let entry = level.callers.get(caller).is_some_and(|(_, _, e)| *e);
                    // A caller whose name many files define cannot be followed by name.
                    let shared = levels.get(depth + 1).is_some_and(|l| l.ambiguous(caller));
                    if entry {
                        entries.insert(format!("{caller} ({})", site.file));
                        impact.chains.push(c);
                    } else if shared {
                        impact.chains.push(c);
                    } else {
                        next.push(c);
                    }
                }
            }
            next.sort();
            next.dedup();
            next.truncate(40);
            frontier = next;
        }
        for c in frontier.into_iter().take(8) {
            if c.len() > 1 && !impact.chains.contains(&c) {
                impact.chains.push(c);
            }
        }
        impact.chains.truncate(12);
        impact.entry_points = entries.into_iter().take(12).collect();
        impact.tests = tests.into_iter().take(20).collect();
        impact.calls = callees
            .iter()
            .filter_map(|c| signatures.get(c).cloned())
            .take(12)
            .collect();
        map.impacts.push(impact);
    }
    map
}

static CALL_NAME: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"([A-Za-z_][\w]*)\s*\(").ok());

/// `name -> "file:line  signature  # first doc line"` for names defined at `rev`.
fn signatures_of(repo: &Path, rev: &str, names: &[String]) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    if names.is_empty() {
        return out;
    }
    let files: Vec<String> = crate::scope::grep(repo, rev, names, true, true, &[])
        .into_iter()
        .filter(|p| is_source(p) && !is_test_path(p))
        .take(400)
        .collect();
    let wanted: BTreeSet<&str> = names.iter().map(String::as_str).collect();
    for (path, src) in crate::scope::read(repo, rev, &files, READ_BYTES) {
        let lines: Vec<&str> = src.lines().collect();
        for (name, s, _) in function_spans(&path, &src) {
            if !wanted.contains(name.as_str()) || out.contains_key(&name) {
                continue;
            }
            let i = s as usize - 1;
            let sig = lines.get(i).map_or("", |l| l.trim());
            // The first documentation line just after or before it.
            let doc = lines
                .get(i + 1)
                .map(|l| l.trim())
                .filter(|l| l.starts_with("\"\"\"") || l.starts_with("'''") || l.starts_with("///"))
                .or_else(|| {
                    lines.get(i.wrapping_sub(1)).map(|l| l.trim()).filter(|l| {
                        l.starts_with("///") || l.starts_with("* ") || l.starts_with("/**")
                    })
                })
                .map(|d| d.trim_matches(['"', '\'', '/', '*', ' ']).to_owned())
                .filter(|d| !d.is_empty());
            let mut entry = format!("{path}:{s}  {}", sig.chars().take(160).collect::<String>());
            if let Some(d) = doc {
                let _ = write!(entry, "  # {}", d.chars().take(100).collect::<String>());
            }
            out.insert(name, entry);
        }
    }
    out
}

/// One line per changed function for people: entry points, test reach.
pub fn summary_lines(map: &CodeMap) -> Vec<String> {
    map.impacts
        .iter()
        .filter(|i| i.existing)
        .map(|i| {
            if i.ambiguous {
                return format!(
                    "{} ({}:{}): a name several classes define, so its callers are not traced by name",
                    i.symbol, i.file, i.line
                );
            }
            let users = i.call_sites.iter().filter(|s| !s.test).count();
            let mut s = format!(
                "{} ({}:{}): {} call site(s)",
                i.symbol, i.file, i.line, users
            );
            if !i.entry_points.is_empty() {
                let _ = write!(s, "; reached from {}", i.entry_points.join(", "));
            }
            if i.tests.is_empty() {
                s.push_str("; no test reaches it");
            } else {
                let _ = write!(s, "; {} test(s) reach it", i.tests.len());
            }
            s
        })
        .collect()
}

/// Shares of the context budget, in the order sections are filled.
const SHARES: [(&str, usize); 4] = [
    ("changed", 40),
    ("impact", 15),
    ("call_sites", 25),
    ("contracts", 20),
];

/// The reviewers' context: the changed functions in full, the impact map,
/// call sites and the contracts of called functions, each within its share
/// of `budget` characters. Space a section does not use goes to the next.
/// What did not fit is named, so a reviewer knows the view is partial.
/// `changed_defs` is the changed code, already rendered.
pub fn pack(map: &CodeMap, changed_defs: &str, budget: usize) -> String {
    let mut out = String::new();
    let mut carry = 0usize;
    let mut left_out: Vec<String> = Vec::new();
    for (section, share) in SHARES {
        let room = budget * share / 100 + carry;
        let mut text = String::new();
        let mut dropped = 0usize;
        match section {
            "changed" => {
                for block in changed_defs.split("\n# ").filter(|b| !b.trim().is_empty()) {
                    let block = if block.starts_with("# ") {
                        block.to_owned()
                    } else {
                        format!("# {block}")
                    };
                    if text.len() + block.len() + 1 > room {
                        dropped += 1;
                        continue;
                    }
                    text.push_str(&block);
                    text.push('\n');
                }
                if dropped > 0 {
                    left_out.push(format!("{dropped} changed definition(s)"));
                }
            }
            "impact" => {
                let mut lines = vec!["# Impact map (who depends on the changed code)".to_owned()];
                for i in &map.impacts {
                    if i.ambiguous {
                        lines.push(format!(
                            "- changed {} at {}:{} (a name several classes define; callers not traced)",
                            i.symbol, i.file, i.line
                        ));
                        continue;
                    }
                    let mut l = format!(
                        "- {} {} at {}:{}",
                        if i.existing { "changed" } else { "new" },
                        i.symbol,
                        i.file,
                        i.line
                    );
                    for c in i.chains.iter().take(4) {
                        let _ = write!(l, "\n    {}", c.join(" <- "));
                    }
                    if !i.entry_points.is_empty() {
                        let _ = write!(l, "\n    entry points: {}", i.entry_points.join(", "));
                    }
                    if i.tests.is_empty() {
                        if i.existing {
                            l.push_str("\n    no test reaches it");
                        }
                    } else {
                        let _ = write!(
                            l,
                            "\n    tests: {}{}",
                            i.tests
                                .iter()
                                .take(6)
                                .cloned()
                                .collect::<Vec<_>>()
                                .join(", "),
                            if i.tests.len() > 6 {
                                format!(" (+{})", i.tests.len() - 6)
                            } else {
                                String::new()
                            }
                        );
                    }
                    lines.push(l);
                }
                if map.truncated {
                    lines.push(
                        "(callers of very widely used functions were not all followed)".into(),
                    );
                }
                for l in lines {
                    if text.len() + l.len() + 1 > room {
                        dropped += 1;
                        continue;
                    }
                    text.push_str(&l);
                    text.push('\n');
                }
                if dropped > 0 {
                    left_out.push(format!("{dropped} impact map entr(ies)"));
                }
            }
            "call_sites" => {
                text.push_str("# Call sites\n");
                // Round robin over symbols, production code first, so one
                // widely used function does not take all the room.
                let lists: Vec<Vec<&CallSite>> = map
                    .impacts
                    .iter()
                    .map(|i| i.call_sites.iter().collect())
                    .collect();
                let mut idx = vec![0usize; lists.len()];
                let mut total = 0usize;
                let all: usize = lists.iter().map(Vec::len).sum();
                loop {
                    let mut progressed = false;
                    for (k, list) in lists.iter().enumerate() {
                        let Some(site) = list.get(idx[k]) else {
                            continue;
                        };
                        idx[k] += 1;
                        progressed = true;
                        let l = format!(
                            "{}:{}{} {}\n",
                            site.file,
                            site.line,
                            site.caller
                                .as_deref()
                                .map(|c| format!(" in {c}"))
                                .unwrap_or_default(),
                            site.text
                        );
                        if text.len() + l.len() > room {
                            continue;
                        }
                        text.push_str(&l);
                        total += 1;
                    }
                    if !progressed {
                        break;
                    }
                }
                if total == 0 {
                    text.clear();
                }
                if all > total {
                    left_out.push(format!("{} call site(s)", all - total));
                }
            }
            _ => {
                let sigs: BTreeSet<&String> =
                    map.impacts.iter().flat_map(|i| i.calls.iter()).collect();
                if !sigs.is_empty() {
                    text.push_str(
                        "# What the changed code calls (definitions in this repository)\n",
                    );
                    for s in sigs {
                        if text.len() + s.len() + 1 > room {
                            dropped += 1;
                            continue;
                        }
                        text.push_str(s);
                        text.push('\n');
                    }
                    if dropped > 0 {
                        left_out.push(format!("{dropped} called definition(s)"));
                    }
                }
            }
        }
        carry = room.saturating_sub(text.len());
        if !text.is_empty() {
            out.push_str(&text);
            out.push('\n');
        }
    }
    if !left_out.is_empty() {
        let _ = writeln!(
            out,
            "(Left out for space: {}. Do not assume they are unaffected.)",
            left_out.join(", ")
        );
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    fn git(dir: &Path, args: &[&str]) {
        let ok = Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(["-c", "user.name=t", "-c", "user.email=t@t"])
            .args(args)
            .status()
            .map(|s| s.success())
            .unwrap_or(false);
        assert!(ok, "git {args:?}");
    }

    fn repo() -> tempfile::TempDir {
        let d = tempfile::tempdir().unwrap();
        let p = d.path();
        std::fs::create_dir_all(p.join("shop")).unwrap();
        std::fs::create_dir_all(p.join("tests")).unwrap();
        std::fs::write(
            p.join("shop/pricing.py"),
            "def rate(total):\n    \"\"\"Discount for an order total.\"\"\"\n    if total > 100:\n        return 0.1\n    return 0.0\n\n\ndef shipping(total):\n    return 5\n",
        )
        .unwrap();
        std::fs::write(
            p.join("shop/checkout.py"),
            "from shop.pricing import rate, shipping\n\n\ndef order_total(total):\n    return total * (1 - rate(total)) + shipping(total)\n",
        )
        .unwrap();
        std::fs::write(
            p.join("shop/views.py"),
            "from shop.checkout import order_total\n\n\n@app.post(\"/checkout\")\ndef checkout(request):\n    return order_total(request.total)\n",
        )
        .unwrap();
        std::fs::write(
            p.join("tests/test_checkout.py"),
            "from shop.checkout import order_total\n\n\ndef test_total():\n    assert order_total(10) == 15\n",
        )
        .unwrap();
        git(p, &["init", "-q", "-b", "main"]);
        git(p, &["add", "-A"]);
        git(p, &["commit", "-qm", "base"]);
        std::fs::write(
            p.join("shop/pricing.py"),
            "def rate(total):\n    \"\"\"Discount for an order total.\"\"\"\n    if total > 200:\n        return 0.1\n    return 0.0\n\n\ndef shipping(total):\n    return 0 if total > 50 else 5\n",
        )
        .unwrap();
        git(p, &["commit", "-qam", "change"]);
        d
    }

    #[test]
    fn callers_entry_points_and_tests_of_a_changed_function_are_mapped() {
        let d = repo();
        let changed = crate::diff::changed_lines(d.path(), "HEAD~1", "HEAD").unwrap();
        let map = build(d.path(), "HEAD~1", "HEAD", &changed);
        let rate = map.impacts.iter().find(|i| i.symbol == "rate").unwrap();
        assert!(rate.existing);
        assert_eq!(rate.call_sites.len(), 1, "{rate:?}");
        assert_eq!(rate.chains, [vec!["rate", "order_total", "checkout"]]);
        assert_eq!(rate.entry_points, ["checkout (shop/views.py)"]);
        assert_eq!(rate.tests, ["tests/test_checkout.py::test_total"]);
        let lines = summary_lines(&map);
        assert!(lines[0].contains("reached from checkout"), "{lines:?}");
    }

    #[test]
    fn the_context_keeps_every_section_within_budget_and_names_what_it_left_out() {
        let d = repo();
        let changed = crate::diff::changed_lines(d.path(), "HEAD~1", "HEAD").unwrap();
        let map = build(d.path(), "HEAD~1", "HEAD", &changed);
        let defs = "# shop/pricing.py — rate\n    1 def rate(total):\n";
        let full = pack(&map, defs, 10_000);
        assert!(full.contains("# Impact map"), "{full}");
        assert!(full.contains("rate <- order_total <- checkout"));
        assert!(full.contains("shop/checkout.py:5 in order_total"));
        assert!(!full.contains("Left out"));
        let small = pack(&map, defs, 300);
        assert!(small.len() < 700, "{}", small.len());
        assert!(small.contains("Left out for space"), "{small}");
    }

    #[test]
    fn a_method_name_many_classes_define_is_not_traced() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path();
        for c in ["Order", "Quote", "Invoice"] {
            std::fs::write(
                p.join(format!("{c}.php")),
                format!("<?php\nclass {c} {{\n    public function getData($k)\n    {{\n        return $this->d[$k];\n    }}\n}}\n"),
            )
            .unwrap();
        }
        std::fs::write(
            p.join("Controller.php"),
            "<?php\nclass SaveController {\n    public function execute()\n    {\n        return $this->quote->getData('x');\n    }\n}\n",
        )
        .unwrap();
        git(p, &["init", "-q", "-b", "main"]);
        git(p, &["add", "-A"]);
        git(p, &["commit", "-qm", "base"]);
        let src = std::fs::read_to_string(p.join("Order.php")).unwrap();
        std::fs::write(
            p.join("Order.php"),
            src.replace("$this->d[$k]", "$this->d[$k] ?? null"),
        )
        .unwrap();
        git(p, &["commit", "-qam", "change"]);
        let changed = crate::diff::changed_lines(p, "HEAD~1", "HEAD").unwrap();
        let map = build(p, "HEAD~1", "HEAD", &changed);
        let i = &map.impacts[0];
        assert!(i.ambiguous, "{i:?}");
        assert!(i.entry_points.is_empty() && i.chains.is_empty());
        assert!(map.untested().is_empty());
    }

    #[test]
    fn a_call_is_not_a_definition_or_a_longer_name() {
        assert!(calls("    x = rate(total)", "rate"));
        assert!(!calls("def rate(total):", "rate"));
        assert!(!calls("    x = first_rate(total)", "rate"));
        assert!(!calls("    x = rates(total)", "rate"));
        assert!(calls("    $this->rate($x);", "rate"));
    }
}
