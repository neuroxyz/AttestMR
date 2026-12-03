//! Problems model reviewers often miss, found without a model:
//! - database queries and remote calls inside loops (N+1, a request per item);
//! - functions a change removes or renames while code still calls them;
//! - new helpers that duplicate one the repository already has.
//!
//! Each is a lead, not a verdict: it is shown in the report and handed to the
//! reviewers, whose proof (a test that counts queries, a call that now
//! fails) is what blocks. The scan is textual, so it covers every language
//! the same way and is deliberately narrow: only loops and calls on lines the
//! change touches, outside tests.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::LazyLock;

use regex::Regex;
use serde::{Deserialize, Serialize};

use crate::cheating::FileVersions;
use crate::diff::ChangedLines;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CallKind {
    /// A query per iteration.
    Database,
    /// An HTTP or RPC request per iteration.
    Remote,
    /// A related record loaded lazily per iteration (Django, Rails,
    /// Hibernate, Entity Framework, Eloquent).
    LazyLoad,
    /// A list query that loads each row's EAGER association separately.
    EagerPerRow,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QueryInLoop {
    pub file: String,
    /// Line of the call inside the loop.
    pub line: u32,
    /// Line where the loop starts.
    pub loop_line: u32,
    pub kind: CallKind,
    pub evidence: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BrokenCaller {
    pub symbol: String,
    /// File that defined it before the change.
    pub removed_from: String,
    /// Where it is still called: `path:line`.
    pub called_at: Vec<String>,
    /// Set when the function still exists but now needs more arguments
    /// than these calls pass: `needs 3 arguments`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signature: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Duplicate {
    pub name: String,
    /// The new definition: `path:line`.
    pub added_at: String,
    /// The existing one with the same name: `path:line`.
    pub existing: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BlindSpots {
    pub query_loops: Vec<QueryInLoop>,
    /// Queries that load a whole table.
    #[serde(default)]
    pub unbounded_queries: Vec<crate::orm::UnboundedQuery>,
    /// SQL built from values, file paths built from parameters.
    #[serde(default)]
    pub security: Vec<crate::security_leads::SecurityLead>,
    /// Missing-value and missing-authorization leads.
    #[serde(default)]
    pub safety: Vec<crate::safety_leads::SafetyLead>,
    pub broken_callers: Vec<BrokenCaller>,
    pub duplicates: Vec<Duplicate>,
    /// Business rules changed inside existing functions; for a person to
    /// confirm, not problems in themselves, so not counted by `is_empty`.
    #[serde(default)]
    pub rule_changes: Vec<crate::rules::RuleChange>,
}

impl BlindSpots {
    pub fn is_empty(&self) -> bool {
        self.query_loops.is_empty()
            && self.unbounded_queries.is_empty()
            && self.security.is_empty()
            && self.safety.is_empty()
            && self.broken_callers.is_empty()
            && self.duplicates.is_empty()
    }
}

/// Source file extensions the scan reads.
pub const SOURCE_EXTENSIONS: &[&str] = &[
    "py", "js", "jsx", "mjs", "cjs", "ts", "tsx", "mts", "cts", "go", "java", "kt", "kts", "cs",
    "php", "rb", "rs", "swift", "dart", "scala", "c", "cc", "cpp", "h", "hpp",
];

pub(crate) fn ext(path: &str) -> &str {
    path.rsplit_once('.').map_or("", |(_, e)| e)
}

pub fn is_source(path: &str) -> bool {
    SOURCE_EXTENSIONS.contains(&ext(path))
}

pub fn is_test_path(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    let name = lower.rsplit('/').next().unwrap_or(&lower);
    lower.split('/').any(|c| {
        matches!(
            c,
            "test" | "tests" | "__tests__" | "spec" | "specs" | "testdata" | "fixtures"
        )
    }) || name.starts_with("test_")
        || name.contains("_test.")
        || name.contains(".test.")
        || name.contains(".spec.")
        || name.contains("_spec.")
        || name.ends_with("test.java")
        || name.ends_with("tests.java")
        || name.ends_with("test.kt")
        || name.ends_with("tests.cs")
        || name.ends_with("test.php")
}

/// Whether the language marks blocks by indentation (or `end`) rather than braces.
fn indented(path: &str) -> bool {
    matches!(ext(path), "py" | "rb")
}

static DB_CALLS: LazyLock<Vec<Regex>> = LazyLock::new(|| {
    [
        // Django, SQLAlchemy
        r"\.objects\.(get|filter|exclude|create|get_or_create|update_or_create|count|exists|first|last|values|values_list|aggregate|in_bulk)\(",
        r"\b(db\.)?session\.(query|get|execute|scalar|scalars|merge|refresh)\(",
        // Driver-level calls on the usual handle names
        r"\b(cursor|cur|conn|connection|db|pool|tx|txn|client|database)\.(execute|executemany|query|query_row|queryRow|fetch|fetchrow|fetchval|fetch_one|fetch_all|fetch_optional|Query|QueryRow|QueryContext|QueryRowContext|Exec|ExecContext|Get|Select|First|Find|Take|Raw|prepare|Prepare)\(",
        // Spring Data, MyBatis, TypeORM, DAOs
        r"\b\w*(Repository|Repo|repository|repo|Dao|DAO|Mapper|mapper)\w*\.(find|get|read|save|delete|count|exists|load|select|query|insert|update|fetch)\w*\(",
        // The same in PHP: `$this->productRepository->getById($id)`
        r"\w*(Repository|repository|Dao|Mapper|ResourceModel|resourceModel)\w*->(find|get|read|save|delete|count|exists|load|select|query|insert|update|fetch)\w*\(",
        // Magento models and collections: `$product->load($id)`,
        // `$this->collectionFactory->create()` per item
        r"->load\(\s*\$",
        r"\w*[Cc]ollectionFactory->create\(",
        r"\b(jdbcTemplate|namedParameterJdbcTemplate)\.\w+\(",
        r"\b(entityManager|em|session|getSession\(\)|getCurrentSession\(\))\.(find|createQuery|createNativeQuery|createNamedQuery|merge|refresh|persist|remove|get|load|byId)\(",
        // Spring Data derived queries, whatever the field is called (`owners.findById`)
        r"\.(findById|findAllById|getById|getReferenceById|existsById|(find|findAll|findFirst|findTop\d*|exists|count|delete|get|read|query|stream)By[A-Z]\w*)\(",
        // Prisma
        r"\bprisma\.\w+\.(find\w*|create\w*|update\w*|upsert|delete\w*|count|aggregate|groupBy)\(",
        // ActiveRecord, Sequelize, Mongoose, TypeORM entities, GORM models
        r"\b[A-Z]\w*\.(find|findOne|findAll|findById|findByPk|findOneBy|findBy|find_by|find_by!|where|exists\?|pluck|count)[\(\s]",
        // Eloquent and Laravel's query builder
        r"\b[A-Z]\w*::(find|findOrFail|where|whereIn|first|firstOrFail|all|query|count)\(",
        r"\bDB::(table|select|insert|update|delete|statement)\(",
        // PDO, mysqli, wpdb
        r"->(query|prepare|execute|get_results|get_row|get_var)\(",
        // Entity Framework
        r"\b(_?context|_?ctx|_?db|_?dbContext)\.\w+\.(Find|FindAsync|First\w*|Single\w*|Where|Any\w*|Count\w*|ToList\w*)\(",
        // sqlx, Diesel
        r"\bsqlx::query",
        r"\.(load|get_result|get_results|first|execute)\(\s*&?(mut\s+)?conn",
        // MongoDB collections
        r"\b\w*(collection|coll|Collection)\w*\.(find\w*|insert\w*|update\w*|delete\w*|count\w*|aggregate)\(",
    ]
    .iter()
    .filter_map(|p| Regex::new(p).ok())
    .collect()
});

static REMOTE_CALLS: LazyLock<Vec<Regex>> = LazyLock::new(|| {
    [
        r"\b(requests|httpx)\.(get|post|put|patch|delete|head|request)\(",
        r"\b(http|httpClient|_httpClient|restTemplate|webClient|axios|got|ky|session|client)\.(get|post|put|patch|delete|request|send|exchange|getForObject|postForObject|getForEntity|GetAsync|PostAsync|PutAsync|SendAsync|GetStringAsync|GetFromJsonAsync)\w*\(",
        r"(^|[^\w.])fetch\(",
        r"\bhttp\.(Get|Post|Head|PostForm)\(",
        r"\burllib\.request\.urlopen\(",
        r"\b(Net::HTTP|HTTParty|Faraday|RestClient)\.(get|post|put|patch|delete|head|start|request|execute)\b",
        r"\bcurl_exec\(",
        r"\breqwest::get\(",
    ]
    .iter()
    .filter_map(|p| Regex::new(p).ok())
    .collect()
});

static BRACE_LOOP: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(
        r"\b(for|foreach|while)\b|\.(forEach|ForEach|map|flatMap|flat_map|for_each|each|Select|SelectMany|filter|reduce|collect)\s*[\({]",
    )
    .ok()
});

static PY_LOOP: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"^\s*(async\s+)?(for|while)\b.*:\s*(#.*)?$").ok());

static RB_LOOP: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(r"^\s*(for|while|until)\b|\.(each|each_with_index|each_with_object|map|flat_map|find_each|select|reject|times)\b[^{]*\b(do)\b").ok()
});

/// Text with string literals and line comments blanked, so brackets and
/// calls inside them do not count. Byte positions are kept.
pub(crate) fn code_only(line: &str, hash_comments: bool) -> String {
    let mut out = String::with_capacity(line.len());
    let mut quote: Option<char> = None;
    let mut escaped = false;
    let mut prev = '\0';
    for c in line.chars() {
        match quote {
            Some(q) => {
                if escaped {
                    escaped = false;
                } else if c == '\\' {
                    escaped = true;
                } else if c == q {
                    quote = None;
                }
                out.push(if c == q && quote.is_none() { c } else { ' ' });
                for _ in 1..c.len_utf8() {
                    out.push(' ');
                }
            }
            None => {
                if (c == '/' && prev == '/') || (hash_comments && c == '#') {
                    // Drop the comment, keeping the earlier `/` as a space.
                    if c == '/' {
                        out.pop();
                        out.push(' ');
                    }
                    break;
                }
                if matches!(c, '"' | '\'' | '`') {
                    quote = Some(c);
                }
                out.push(c);
            }
        }
        prev = c;
    }
    out
}

/// `/* ... */` comments blanked (newlines kept), so a `for` in a doc
/// comment is not a loop and a bracket in one does not count.
fn without_block_comments(src: &str) -> String {
    let mut out = String::with_capacity(src.len());
    let mut chars = src.chars().peekable();
    let mut inside = false;
    while let Some(c) = chars.next() {
        if !inside && c == '/' && chars.peek() == Some(&'*') {
            inside = true;
            chars.next();
            out.push_str("  ");
        } else if inside && c == '*' && chars.peek() == Some(&'/') {
            inside = false;
            chars.next();
            out.push_str("  ");
        } else if inside {
            out.push(if c == '\n' { '\n' } else { ' ' });
        } else {
            out.push(c);
        }
    }
    out
}

/// Line ranges (1-based, inclusive) of loop bodies, with the loop's first line.
/// Each loop's first line, the line and byte column where its body starts
/// (after a `for (...)` header, which runs once), and its last line.
pub(crate) fn loop_bodies(path: &str, src: &str) -> Vec<(u32, u32, u32, usize)> {
    let stripped;
    let src = if indented(path) {
        src
    } else {
        stripped = without_block_comments(src);
        &stripped
    };
    let lines: Vec<&str> = src.lines().collect();
    let mut out = Vec::new();
    if indented(path) {
        let header = if ext(path) == "py" {
            PY_LOOP.as_ref()
        } else {
            RB_LOOP.as_ref()
        };
        let Some(header) = header else {
            return out;
        };
        let indent = |l: &str| l.len() - l.trim_start().len();
        for (i, raw) in lines.iter().enumerate() {
            let line = code_only(raw, true);
            if !header.is_match(&line) {
                continue;
            }
            let base = indent(raw);
            let mut end = i;
            for (j, next) in lines.iter().enumerate().skip(i + 1) {
                if next.trim().is_empty() {
                    continue;
                }
                if indent(next) <= base {
                    break;
                }
                end = j;
            }
            if end > i {
                out.push((i as u32 + 1, i as u32 + 2, end as u32 + 1, 0));
            }
        }
        return out;
    }
    let Some(header) = BRACE_LOOP.as_ref() else {
        return out;
    };
    let code: Vec<String> = lines.iter().map(|l| code_only(l, false)).collect();
    for (i, line) in code.iter().enumerate() {
        for m in header.find_iter(line) {
            let keyword = m.as_str().trim_start_matches('.');
            let is_method = m.as_str().starts_with('.');
            // `for (...) {`: skip the parenthesised header, then take the
            // braced block. `.map(x -> ...)`: the call's parentheses are the body.
            let mut depth = 0i32;
            let mut skipping_header =
                !is_method && line[m.end()..].trim_start().starts_with('(') && keyword != "each";
            // Only a parenthesised header can end at `;` without a body
            // (`while (x) step();`); Go's `for i := 0; i < n; i++ {` cannot.
            let parenthesised = skipping_header;
            let mut started = false;
            let mut body_at = (i, 0usize);
            let mut end_line = None;
            'scan: for (j, l) in code.iter().enumerate().skip(i) {
                // A method match ends on its own bracket, which opens the body.
                let from = match (j == i, is_method) {
                    (true, true) => m.end() - 1,
                    (true, false) => m.end(),
                    (false, _) => 0,
                };
                for (k, c) in l[from..].char_indices() {
                    match c {
                        '(' | '[' | '{' => {
                            if !skipping_header && !started {
                                started = true;
                                body_at = (j, from + k);
                                depth = 0;
                            }
                            depth += 1;
                        }
                        ')' | ']' | '}' => {
                            depth -= 1;
                            if depth == 0 {
                                if skipping_header {
                                    skipping_header = false;
                                } else if started {
                                    end_line = Some(j);
                                    break 'scan;
                                }
                            }
                            if depth < 0 {
                                break 'scan;
                            }
                        }
                        ';' if parenthesised && !started && !skipping_header && depth == 0 => {
                            break 'scan
                        }
                        _ => {}
                    }
                }
                if j > i + 400 {
                    break;
                }
            }
            if let Some(end) = end_line {
                out.push((
                    i as u32 + 1,
                    body_at.0 as u32 + 1,
                    end as u32 + 1,
                    body_at.1,
                ));
            }
        }
    }
    out
}

fn first_match(regexes: &[Regex], line: &str) -> bool {
    regexes.iter().any(|r| r.is_match(line))
}

/// Queries and remote calls inside loops, where the loop or the call is on
/// a changed line.
/// Folders of code that runs once or offline (data seeding, fixtures,
/// scripts, migrations), where a query per item is how it is written.
pub fn batch_or_dev_path(path: &str) -> bool {
    path.split('/').rev().skip(1).any(|d| {
        matches!(
            d.to_ascii_lowercase().as_str(),
            "development"
                | "devtools"
                | "seed"
                | "seeds"
                | "seeders"
                | "fixtures"
                | "factories"
                | "scripts"
                | "script"
                | "bin"
                | "tools"
                | "migrations"
                | "migration"
        )
    })
}

pub fn query_loops(files: &[FileVersions], changed: &ChangedLines) -> Vec<QueryInLoop> {
    let mut out = Vec::new();
    for f in files {
        let (Some(head), true) = (
            &f.head,
            is_source(&f.path) && !is_test_path(&f.path) && !batch_or_dev_path(&f.path),
        ) else {
            continue;
        };
        let Some(touched) = changed.files.get(&f.path) else {
            continue;
        };
        let lines: Vec<&str> = head.lines().collect();
        let hash = indented(&f.path);
        let mut seen = BTreeSet::new();
        for (loop_line, body_start, body_end, col) in loop_bodies(&f.path, head) {
            for n in body_start..=body_end {
                let Some(raw) = lines.get(n as usize - 1) else {
                    continue;
                };
                if !touched.contains(&n) && !touched.contains(&loop_line) {
                    continue;
                }
                let mut code = code_only(raw, hash);
                // The header (`foreach ($repo->getList() as $p)`) runs once.
                if n == body_start && col > 0 {
                    code = code.get(col..).unwrap_or("").to_owned();
                }
                let kind = if first_match(&DB_CALLS, &code) {
                    CallKind::Database
                } else if first_match(&REMOTE_CALLS, &code) {
                    CallKind::Remote
                } else {
                    continue;
                };
                if seen.insert(n) {
                    out.push(QueryInLoop {
                        file: f.path.clone(),
                        line: n,
                        loop_line,
                        kind,
                        evidence: raw.trim().chars().take(160).collect(),
                    });
                }
            }
        }
        // Python comprehensions and generator expressions loop too:
        // `[Order.objects.get(id=i) for i in ids]`.
        if ext(&f.path) == "py" {
            for (i, raw) in lines.iter().enumerate() {
                let n = i as u32 + 1;
                if seen.contains(&n) || !touched.contains(&n) {
                    continue;
                }
                let code = code_only(raw, true);
                // The element expression, which runs once per item.
                let Some(element) = COMPREHENSION
                    .as_ref()
                    .and_then(|r| r.captures(&code))
                    .and_then(|c| c.get(1))
                    .map(|m| m.as_str().to_owned())
                else {
                    continue;
                };
                let element = element.as_str();
                let kind = if first_match(&DB_CALLS, element) {
                    CallKind::Database
                } else if first_match(&REMOTE_CALLS, element) {
                    CallKind::Remote
                } else {
                    continue;
                };
                seen.insert(n);
                out.push(QueryInLoop {
                    file: f.path.clone(),
                    line: n,
                    loop_line: n,
                    kind,
                    evidence: raw.trim().chars().take(160).collect(),
                });
            }
        }
        out.extend(lazy_loads(&f.path, head, touched, &seen));
    }
    out
}

/// The `for x in` of a comprehension: after an opening bracket on the line.
static COMPREHENSION: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"([\[({].*?)\s(?:async\s+)?for\s+[\w, ()]+\s+in\s").ok());

static DJANGO_ITER: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(r"^\s*for\s+(\w+)\s+in\s+[\w.]*\.objects\.[\w().,=\s'\x22-]*:").ok()
});
static RAILS_ITER: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(r"\b[A-Z]\w*(\.(all|where\([^)]*\)|order\([^)]*\)|limit\([^)]*\)))+\.(each|map|find_each)\s*(do)?\s*\|(\w+)\|").ok()
});

/// A queryset iterated without `select_related`/`prefetch_related` (or a
/// relation without `includes`) whose rows' relations are read in the loop.
fn lazy_loads(
    path: &str,
    src: &str,
    touched: &BTreeSet<u32>,
    seen: &BTreeSet<u32>,
) -> Vec<QueryInLoop> {
    let mut out = Vec::new();
    let lines: Vec<&str> = src.lines().collect();
    let (iter, eager) = match ext(path) {
        "py" => (DJANGO_ITER.as_ref(), ["select_related", "prefetch_related"]),
        "rb" => (RAILS_ITER.as_ref(), ["includes(", "preload("]),
        _ => return out,
    };
    let Some(iter) = iter else {
        return out;
    };
    for (start, body_start, body_end, _) in loop_bodies(path, src) {
        let Some(header) = lines.get(start as usize - 1) else {
            continue;
        };
        if eager.iter().any(|e| header.contains(e)) {
            continue;
        }
        let Some(var) = iter
            .captures(header)
            .and_then(|c| c.get(1).filter(|_| ext(path) == "py").or_else(|| c.get(5)))
        else {
            continue;
        };
        let Ok(chain) = Regex::new(&format!(r"\b{}\.(\w+)\.\w+", regex::escape(var.as_str())))
        else {
            continue;
        };
        for n in body_start..=body_end {
            let Some(raw) = lines.get(n as usize - 1) else {
                continue;
            };
            if seen.contains(&n) || (!touched.contains(&n) && !touched.contains(&start)) {
                continue;
            }
            let code = code_only(raw, true);
            if chain.is_match(&code) {
                out.push(QueryInLoop {
                    file: path.to_owned(),
                    line: n,
                    loop_line: start,
                    kind: CallKind::LazyLoad,
                    evidence: raw.trim().chars().take(160).collect(),
                });
                break;
            }
        }
    }
    out
}

pub(crate) static DEFINITIONS: LazyLock<Vec<(&'static [&'static str], Regex)>> = LazyLock::new(
    || {
        let defs: &[(&[&str], &str)] = &[
            // `def f(`, and Python 3.12's generic `def f[T](`
            (&["py"], r"^\s*(?:async\s+)?def\s+(\w+)\s*[\[(]"),
            (&["rb"], r"^\s*def\s+(?:self\.)?(\w+[?!]?)"),
            (&["go"], r"^func\s+(?:\([^)]*\)\s*)?(\w+)\s*[\[(]"),
            (&["rs"], r"\bfn\s+(\w+)\s*[<(]"),
            (&["php"], r"\bfunction\s+(\w+)\s*\("),
            (
                &["kt", "kts"],
                r"\bfun\s+(?:<[^>]*>\s*)?(?:[\w.]+\.)?(\w+)\s*\(",
            ),
            (&["swift"], r"\bfunc\s+(\w+)\s*[<(]"),
            (
                &["js", "jsx", "mjs", "cjs", "ts", "tsx", "mts", "cts"],
                r"(?:\bfunction\s*\*?\s+(\w+)\s*[<(]|^\s*(?:export\s+)?(?:const|let|var)\s+(\w+)\s*=\s*(?:async\s+)?(?:function\b|\([^)]*\)\s*(?::[^=]+)?=>|\w+\s*=>))",
            ),
            (
                &["java", "cs", "dart", "scala"],
                r"^\s*(?:(?:public|private|protected|internal|static|final|abstract|override|virtual|async|synchronized|sealed|partial|def)\s+)+[\w<>\[\],.?]+\s+(\w+)\s*\(",
            ),
            // Interface and abstract methods, often written without modifiers:
            // `List<PetType> findPetTypes();`
            (
                &["java", "cs", "dart"],
                r"^\s*(?:@\w+(?:\([^)]*\))?\s+)*[\w<>\[\],.?]+\s+(\w+)\s*\([^)]*\)\s*(?:throws\s+[\w.,\s]+)?;",
            ),
        ];
        defs.iter()
            .filter_map(|(exts, p)| Regex::new(p).ok().map(|r| (*exts, r)))
            .collect()
    },
);

/// Whether `line` of the file at `path` defines `name`.
pub(crate) fn defines(path: &str, line: &str, name: &str) -> bool {
    let e = ext(path);
    DEFINITIONS
        .iter()
        .filter(|(exts, _)| exts.contains(&e))
        .any(|(_, re)| {
            re.captures(line)
                .and_then(|c| {
                    c.iter()
                        .skip(1)
                        .flatten()
                        .next()
                        .map(|m| m.as_str() == name)
                })
                .unwrap_or(false)
        })
}

/// Names defined in a file, with their lines.
fn defined(path: &str, src: &str) -> BTreeMap<String, u32> {
    let e = ext(path);
    let mut out = BTreeMap::new();
    for (exts, re) in DEFINITIONS.iter() {
        if !exts.contains(&e) {
            continue;
        }
        for (i, line) in src.lines().enumerate() {
            if let Some(c) = re.captures(line) {
                if let Some(m) = c.iter().skip(1).flatten().next() {
                    out.entry(m.as_str().to_owned()).or_insert(i as u32 + 1);
                }
            }
        }
    }
    out
}

/// Names too generic to say anything when they match: framework hooks,
/// interface methods and one-word verbs exist in many files at once.
fn generic(name: &str) -> bool {
    let n = name.trim_end_matches(['?', '!']);
    n.len() < 5
        || n.starts_with("test")
        || n.starts_with("__")
        || (n.starts_with('_') && n.len() < 8)
        || matches!(
            n,
            "main"
                | "setup"
                | "setUp"
                | "tearDown"
                | "teardown"
                | "render"
                | "handle"
                | "handler"
                | "execute"
                | "process"
                | "create"
                | "update"
                | "delete"
                | "destroy"
                | "index"
                | "store"
                | "validate"
                | "toString"
                | "equals"
                | "hashCode"
                | "constructor"
                | "initialize"
                | "ngOnInit"
                | "invoke"
                | "apply"
                | "build"
                | "configure"
                | "default"
                | "format"
                | "parse"
                | "serialize"
                | "to_dict"
                | "from_dict"
                | "__init__"
                | "Dispose"
                | "dispose"
        )
}

/// Names the change removes from files checked only at run time, and names
/// it adds anywhere: what other files are searched for.
pub fn removed_and_added_names(files: &[FileVersions]) -> (Vec<String>, Vec<String>) {
    let mut removed = BTreeSet::new();
    let mut added = BTreeSet::new();
    for f in files {
        if !is_source(&f.path) || is_test_path(&f.path) {
            continue;
        }
        let before = f
            .base
            .as_deref()
            .map(|b| defined(&f.path, b))
            .unwrap_or_default();
        let after = f
            .head
            .as_deref()
            .map(|h| defined(&f.path, h))
            .unwrap_or_default();
        if checked_at_runtime(&f.path) {
            removed.extend(
                before
                    .keys()
                    .filter(|n| !after.contains_key(*n) && !generic(n))
                    .cloned(),
            );
            // Functions whose parameters changed: their callers are read too.
            if let (Some(b), Some(h)) = (&f.base, &f.head) {
                let (was, now) = (signatures(&f.path, b), signatures(&f.path, h));
                removed.extend(
                    now.iter()
                        .filter(|(n, c)| was.get(*n).is_some_and(|w| *c > w))
                        .map(|(n, _)| n.clone()),
                );
            }
        }
        added.extend(
            after
                .keys()
                .filter(|n| !before.contains_key(*n) && !generic(n) && words(n) >= 2)
                .cloned(),
        );
    }
    (removed.into_iter().collect(), added.into_iter().collect())
}

/// Names whose definition line the change added or edited.
pub fn names_on_changed_lines(files: &[FileVersions]) -> Vec<String> {
    let mut out = BTreeSet::new();
    for f in files {
        let Some(h) = &f.head else { continue };
        let before: BTreeSet<&str> = f.base.as_deref().unwrap_or("").lines().collect();
        let lines: Vec<&str> = h.lines().collect();
        for (name, line) in defined(&f.path, h) {
            let changed = lines
                .get(line as usize - 1)
                .is_some_and(|l| !before.contains(l));
            if changed && !generic(&name) {
                out.insert(name);
            }
        }
    }
    out.into_iter().take(500).collect()
}

/// Names defined in the head version of the changed files.
pub fn defined_names(files: &[FileVersions]) -> Vec<String> {
    let mut out = BTreeSet::new();
    for f in files {
        if let Some(h) = &f.head {
            out.extend(defined(&f.path, h).into_keys().filter(|n| !generic(n)));
        }
    }
    out.into_iter().take(500).collect()
}

/// Languages where a call to a removed function fails only when it runs.
/// Compiled languages report it in the build, and their inherited methods
/// (a redeclaration removed from an interface) would only add noise.
fn checked_at_runtime(path: &str) -> bool {
    matches!(
        ext(path),
        "py" | "rb" | "php" | "js" | "jsx" | "mjs" | "cjs" | "ts" | "tsx" | "mts" | "cts"
    )
}

/// Functions the change removes (or renames) from a file that code in the
/// head revision still calls, when nothing else defines them.
pub fn broken_callers(
    files: &[FileVersions],
    head_sources: &[(String, String)],
) -> Vec<BrokenCaller> {
    // Removed names first: most changes remove none, and then nothing else
    // is read.
    let mut missing: BTreeMap<String, String> = BTreeMap::new();
    for f in files {
        let Some(base) = &f.base else {
            continue;
        };
        if !checked_at_runtime(&f.path) || is_test_path(&f.path) {
            continue;
        }
        let after = f
            .head
            .as_deref()
            .map(|h| defined(&f.path, h))
            .unwrap_or_default();
        for name in defined(&f.path, base).into_keys() {
            if !after.contains_key(&name) && !generic(&name) {
                missing.entry(name).or_insert_with(|| f.path.clone());
            }
        }
    }
    if missing.is_empty() {
        return Vec::new();
    }
    let sources: Vec<(&String, &String, BTreeMap<String, u32>)> = head_sources
        .iter()
        .filter(|(p, _)| is_source(p))
        .map(|(p, s)| (p, s, defined(p, s)))
        .collect();
    // Defined elsewhere, it still exists.
    for (_, _, declared) in &sources {
        missing.retain(|name, _| !declared.contains_key(name));
    }
    if missing.is_empty() {
        return Vec::new();
    }
    let Some(call) = CALL.as_ref() else {
        return Vec::new();
    };
    let mut called: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for (path, src, declared) in &sources {
        let hash = indented(path);
        for (i, line) in src.lines().enumerate() {
            let code = code_only(line, hash);
            for c in call.captures_iter(&code) {
                let name = &c[1];
                // A declaration of the same name is not a call to it.
                if missing.contains_key(name) && declared.get(name) != Some(&(i as u32 + 1)) {
                    let at = called.entry(name.to_owned()).or_default();
                    if at.len() < 10 {
                        at.push(format!("{path}:{}", i + 1));
                    }
                }
            }
        }
    }
    called
        .into_iter()
        .map(|(symbol, called_at)| BrokenCaller {
            removed_from: missing.get(&symbol).cloned().unwrap_or_default(),
            symbol,
            called_at,
            signature: None,
        })
        .collect()
}

static PY_DEF: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"^(?:async\s+)?def\s+(\w+)\s*(?:\[[^\]]*\])?\(").ok());
static JS_DEF: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(r"^(?:export\s+)?(?:default\s+)?(?:async\s+)?(?:function\s*\*?\s*(\w+)\s*(?:<[^>]*>)?\(|(?:const|let|var)\s+(\w+)\s*=\s*(?:async\s*)?\()").ok()
});

/// The text between the brackets opening at `open` (a `(`), across lines.
fn bracketed(src: &str, open: usize) -> Option<&str> {
    let mut depth = 0;
    for (i, c) in src[open..].char_indices() {
        match c {
            '(' | '[' | '{' => depth += 1,
            ')' | ']' | '}' => {
                depth -= 1;
                if depth == 0 {
                    return src.get(open + 1..open + i);
                }
            }
            _ => {}
        }
    }
    None
}

/// Top-level parts of an argument or parameter list.
fn split_top(list: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut depth = 0;
    let mut cur = String::new();
    for c in list.chars() {
        match c {
            '(' | '[' | '{' | '<' => depth += 1,
            ')' | ']' | '}' | '>' => depth -= 1,
            ',' if depth == 0 => {
                out.push(std::mem::take(&mut cur));
                continue;
            }
            _ => {}
        }
        cur.push(c);
    }
    out.push(cur);
    out.into_iter()
        .map(|p| p.trim().to_owned())
        .filter(|p| !p.is_empty())
        .collect()
}

/// Positional parameters a call must pass, or None when the function takes
/// any number (`*args`, `...rest`) or positional count is not the point.
fn required_positional(path: &str, params: &str) -> Option<usize> {
    let mut n = 0;
    for p in split_top(params) {
        let name = p.split([':', '=']).next().unwrap_or("").trim();
        if ext(path) == "py" {
            if name == "*" || name == "/" {
                if name == "*" {
                    break;
                }
                continue;
            }
            if name.starts_with('*') {
                return None;
            }
            if matches!(name, "self" | "cls") {
                continue;
            }
        } else if name.starts_with("...") {
            return None;
        }
        if !p.contains('=') && !p.trim_end().ends_with('?') && !name.ends_with('?') {
            n += 1;
        }
    }
    Some(n)
}

/// Top-level functions and their required positional parameter counts.
fn signatures(path: &str, src: &str) -> BTreeMap<String, usize> {
    let re = if ext(path) == "py" {
        PY_DEF.as_ref()
    } else {
        JS_DEF.as_ref()
    };
    let Some(re) = re else {
        return BTreeMap::new();
    };
    let mut out = BTreeMap::new();
    let mut offset = 0;
    for line in src.split_inclusive('\n') {
        if let Some(c) = re.captures(line) {
            let name = c.get(1).or_else(|| c.get(2)).map(|m| m.as_str().to_owned());
            let open = offset + c.get(0).map_or(0, |m| m.end()) - 1;
            if let (Some(name), Some(params)) = (name, bracketed(src, open)) {
                if let Some(n) = required_positional(path, params) {
                    out.insert(name, n);
                }
            }
        }
        offset += line.len();
    }
    out
}

/// Functions that now need more positional arguments, with the calls that
/// still pass the old number. Only in languages checked at run time, and
/// only calls passing positional arguments alone: a keyword or a spread may
/// supply the new one.
pub fn signature_breaks(
    files: &[FileVersions],
    head_sources: &[(String, String)],
) -> Vec<BrokenCaller> {
    let mut changed: BTreeMap<String, (String, usize)> = BTreeMap::new();
    for f in files {
        let (Some(base), Some(head)) = (&f.base, &f.head) else {
            continue;
        };
        if !checked_at_runtime(&f.path)
            || is_test_path(&f.path)
            || ext(&f.path) == "rb"
            || ext(&f.path) == "php"
        {
            continue;
        }
        let before = signatures(&f.path, base);
        for (name, now) in signatures(&f.path, head) {
            if before.get(&name).is_some_and(|was| now > *was) && !generic(&name) {
                changed.insert(name, (f.path.clone(), now));
            }
        }
    }
    if changed.is_empty() {
        return Vec::new();
    }
    let mut out = Vec::new();
    for (name, (defined_in, needs)) in &changed {
        let Ok(call) = Regex::new(&format!(r"(?:^|[^\w$.]){}\s*\(", regex::escape(name))) else {
            continue;
        };
        let mut called_at = Vec::new();
        for (path, src) in head_sources {
            if !checked_at_runtime(path) {
                continue;
            }
            for m in call.find_iter(src) {
                let open = m.end() - 1;
                let line = src[..open].matches('\n').count() + 1;
                let line_text = src.lines().nth(line - 1).unwrap_or("");
                // The definition itself is not a call.
                if line_text.trim_start().starts_with("def ")
                    || line_text.contains("function ")
                    || line_text.trim_start().starts_with("async def ")
                {
                    continue;
                }
                let Some(args) = bracketed(src, open) else {
                    continue;
                };
                let parts = split_top(args);
                let spread = parts
                    .iter()
                    .any(|a| a.starts_with('*') || a.starts_with("..."));
                let keywords = parts.iter().any(|a| {
                    a.split_once('=').is_some_and(|(k, v)| {
                        !k.contains(['(', '[', '<', '>', '!']) && !v.starts_with('=')
                    })
                });
                if !spread && !keywords && parts.len() < *needs {
                    called_at.push(format!("{path}:{line}"));
                }
            }
        }
        if !called_at.is_empty() {
            called_at.truncate(10);
            out.push(BrokenCaller {
                symbol: name.clone(),
                removed_from: defined_in.clone(),
                called_at,
                signature: Some(format!("now needs {needs} argument(s)")),
            });
        }
    }
    out
}

/// A name followed by `(`, not after a word character.
static CALL: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"(?:^|[^\w$])([A-Za-z_$][\w$]*[?!]?)\s*\(").ok());

/// Words in a camelCase or snake_case name.
fn words(name: &str) -> usize {
    let mut n = 0;
    let mut prev: Option<char> = None;
    for c in name.chars() {
        if c == '_' {
            prev = None;
            continue;
        }
        let boundary = match prev {
            None => true,
            Some(p) => c.is_uppercase() && (p.is_lowercase() || p.is_ascii_digit()),
        };
        if boundary {
            n += 1;
        }
        prev = Some(c);
    }
    n
}

fn normalized(name: &str) -> String {
    name.chars()
        .filter(|c| *c != '_')
        .flat_map(char::to_lowercase)
        .collect()
}

fn helper_definition(path: &str, line: &str) -> bool {
    let top_level = !line.starts_with([' ', '\t']);
    match ext(path) {
        "java" | "cs" | "scala" | "dart" => line.contains(" static "),
        "kt" | "kts" => top_level || line.contains("companion"),
        "php" | "rb" => top_level,
        _ => top_level || line.trim_start().starts_with("export "),
    }
}

/// New functions named like one that already exists in another file:
/// `format_currency` added while `utils/money.py` has `formatCurrency`.
pub fn duplicates(files: &[FileVersions], head_sources: &[(String, String)]) -> Vec<Duplicate> {
    let changed: BTreeSet<&str> = files.iter().map(|f| f.path.as_str()).collect();
    let mut existing: BTreeMap<String, String> = BTreeMap::new();
    for (path, src) in head_sources {
        if changed.contains(path.as_str()) || is_test_path(path) {
            continue;
        }
        let lines: Vec<&str> = src.lines().collect();
        for (name, line) in defined(path, src) {
            if !helper_definition(path, lines.get(line as usize - 1).copied().unwrap_or("")) {
                continue;
            }
            existing
                .entry(normalized(&name))
                .or_insert_with(|| format!("{path}:{line}"));
        }
    }
    let mut out = Vec::new();
    for f in files {
        let Some(head) = &f.head else {
            continue;
        };
        if !is_source(&f.path) || is_test_path(&f.path) {
            continue;
        }
        let before = f
            .base
            .as_deref()
            .map(|b| defined(&f.path, b))
            .unwrap_or_default();
        let lines: Vec<&str> = head.lines().collect();
        for (name, line) in defined(&f.path, head) {
            if before.contains_key(&name) || generic(&name) || words(&name) < 2 {
                continue;
            }
            // Methods share names across classes by design (interfaces,
            // framework hooks); a helper is a top-level or static function.
            if !helper_definition(&f.path, lines.get(line as usize - 1).copied().unwrap_or("")) {
                continue;
            }
            let key = normalized(&name);
            if key.len() < 8 {
                continue;
            }
            if let Some(at) = existing.get(&key) {
                out.push(Duplicate {
                    name,
                    added_at: format!("{}:{line}", f.path),
                    existing: at.clone(),
                });
            }
        }
    }
    out
}

pub fn analyse(
    files: &[FileVersions],
    changed: &ChangedLines,
    head_sources: &[(String, String)],
) -> BlindSpots {
    // Lock files, vendored and generated code are nobody's review.
    let kept: Vec<FileVersions> = files
        .iter()
        .filter(|f| crate::generated::skipped(&f.path, f.head.as_deref(), None).is_none())
        .cloned()
        .collect();
    let files = kept.as_slice();
    let clock = std::time::Instant::now();
    let lap = |what: &str| tracing::debug!(phase = what, ms = clock.elapsed().as_millis() as u64);
    let mut loops = query_loops(files, changed);
    lap("query loops");
    for l in crate::orm::lazy_associations(files, changed, head_sources)
        .into_iter()
        .chain(crate::orm::eager_list_loads(files, changed, head_sources))
    {
        if !loops.iter().any(|q| q.file == l.file && q.line == l.line) {
            loops.push(l);
        }
    }
    loops.sort_by(|a, b| (&a.file, a.line).cmp(&(&b.file, b.line)));
    lap("orm");
    let rules = crate::rules::rule_changes(files, changed);
    lap("rule changes");
    let unbounded_queries = crate::orm::unbounded_queries(files, changed);
    let security = crate::security_leads::security_leads(files, changed);
    lap("unbounded and security");
    let mut broken = broken_callers(files, head_sources);
    lap("broken callers");
    broken.extend(signature_breaks(files, head_sources));
    lap("signature breaks");
    let duplicates = duplicates(files, head_sources);
    lap("duplicates");
    let safety = crate::safety_leads::safety_leads(files, changed, &rules);
    lap("safety");
    BlindSpots {
        query_loops: loops,
        unbounded_queries,
        security,
        broken_callers: broken,
        duplicates,
        safety,
        rule_changes: rules,
    }
}

/// A short map of the repository for reviewers: its folders with their file
/// counts and a few names, then the neighbours of each changed file, so
/// a review can tell whether the change follows the existing structure.
pub fn repository_map(paths: &[String], changed: &[String], budget: usize) -> String {
    let mut folders: BTreeMap<String, Vec<&str>> = BTreeMap::new();
    for p in paths.iter().filter(|p| is_source(p)) {
        let (dir, name) = p.rsplit_once('/').unwrap_or(("", p.as_str()));
        let key: String = dir.split('/').take(4).collect::<Vec<_>>().join("/");
        folders.entry(key).or_default().push(name);
    }
    let mut out = String::from("Folders (source files):\n");
    for (dir, names) in &folders {
        let shown: Vec<&str> = names.iter().take(6).copied().collect();
        let more = names.len().saturating_sub(shown.len());
        out.push_str(&format!(
            "{}/ {} files: {}{}\n",
            if dir.is_empty() { "." } else { dir },
            names.len(),
            shown.join(", "),
            if more > 0 {
                format!(", +{more}")
            } else {
                String::new()
            }
        ));
        if out.len() > budget / 2 {
            out.push_str("...\n");
            break;
        }
    }
    out.push_str("\nNext to the changed files:\n");
    for c in changed {
        let dir = c.rsplit_once('/').map_or("", |(d, _)| d);
        let siblings: Vec<&str> = paths
            .iter()
            .filter(|p| p.as_str() != c && p.rsplit_once('/').map_or("", |(d, _)| d) == dir)
            .map(|p| p.rsplit('/').next().unwrap_or(p))
            .take(15)
            .collect();
        out.push_str(&format!("{c}: {}\n", siblings.join(", ")));
        if out.len() > budget {
            break;
        }
    }
    out.truncate(out.char_indices().nth(budget).map_or(out.len(), |(i, _)| i));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(path: &str, base: Option<&str>, head: &str) -> FileVersions {
        FileVersions {
            path: path.into(),
            base: base.map(String::from),
            head: Some(head.into()),
        }
    }

    fn all_changed(f: &FileVersions) -> ChangedLines {
        let n = f.head.as_deref().unwrap_or("").lines().count() as u32;
        ChangedLines {
            files: [(f.path.clone(), (1..=n).collect())].into(),
            ..Default::default()
        }
    }

    #[test]
    fn queries_inside_loops_are_found_in_several_languages() {
        let cases = [
            (
                "app/views.py",
                "def totals(ids):\n    out = []\n    for i in ids:\n        order = Order.objects.get(id=i)\n        out.append(order.total)\n    return out\n",
                4,
                CallKind::Database,
            ),
            (
                "src/main/java/a/OrderService.java",
                "class OrderService {\n  List<Order> load(List<Long> ids) {\n    List<Order> out = new ArrayList<>();\n    for (Long id : ids) {\n      out.add(orderRepository.findById(id).orElseThrow());\n    }\n    return out;\n  }\n}\n",
                5,
                CallKind::Database,
            ),
            (
                "src/orders.ts",
                "export async function load(ids: string[]) {\n  return Promise.all(ids.map(async (id) => {\n    return prisma.order.findUnique({ where: { id } });\n  }));\n}\n",
                3,
                CallKind::Database,
            ),
            (
                "orders/load.go",
                "func Load(db *sql.DB, ids []int) {\n\tfor _, id := range ids {\n\t\trow := db.QueryRow(\"select total from orders where id = $1\", id)\n\t\t_ = row\n\t}\n}\n",
                3,
                CallKind::Database,
            ),
            (
                "app/services/prices.rb",
                "def prices(ids)\n  ids.each do |id|\n    Price.find_by(id: id)\n  end\nend\n",
                3,
                CallKind::Database,
            ),
            (
                "shop/totals.py",
                "def totals(ids):\n    return [Order.objects.get(id=i).total for i in ids]\n",
                2,
                CallKind::Database,
            ),
            (
                "app/code/Acme/Report/Model/Totals.php",
                "<?php\nclass Totals {\n  public function sum(array $ids) {\n    foreach ($ids as $id) {\n      $p = $this->productRepository->getById($id);\n    }\n  }\n}\n",
                5,
                CallKind::Database,
            ),
            (
                "src/main/java/com/acme/OrderReport.java",
                "class OrderReport {\n  void run(List<Long> ids) {\n    for (Long id : ids) {\n      Order o = orderDao.readOrderById(id);\n    }\n  }\n}\n",
                4,
                CallKind::Database,
            ),
            (
                "app/code/Acme/Report/Model/Names.php",
                "<?php\nclass Names {\n  public function all($criteria) {\n    foreach ($this->productRepository->getList($criteria)->getItems() as $p) {\n      $names[] = $p->getName();\n    }\n  }\n}\n",
                0,
                CallKind::Database,
            ),
            (
                "src/sync.py",
                "def sync(users):\n    for u in users:\n        requests.post(URL, json=u)\n",
                3,
                CallKind::Remote,
            ),
        ];
        for (path, src, line, kind) in cases {
            let f = file(path, None, src);
            let found = query_loops(std::slice::from_ref(&f), &all_changed(&f));
            // Line 0: a query in the loop's header runs once; nothing to find.
            if line == 0 {
                assert!(found.is_empty(), "{path}: {found:?}");
                continue;
            }
            assert_eq!(found.len(), 1, "{path}: {found:?}");
            assert_eq!((found[0].line, found[0].kind), (line, kind), "{path}");
        }
    }

    #[test]
    fn one_query_before_the_loop_and_untouched_loops_are_not_reported() {
        let src = "def totals(ids):\n    orders = Order.objects.filter(id__in=ids)\n    for o in orders:\n        print(o.total)\n";
        let f = file("app/views.py", None, src);
        assert!(query_loops(std::slice::from_ref(&f), &all_changed(&f)).is_empty());
        // The query is in a loop, but the change touched neither.
        let src = "def a(ids):\n    for i in ids:\n        Order.objects.get(id=i)\n\ndef b():\n    return 1\n";
        let f = file("app/views.py", None, src);
        let changed = ChangedLines {
            files: [(f.path.clone(), [6].into())].into(),
            ..Default::default()
        };
        assert!(query_loops(&[f], &changed).is_empty());
        // A doc comment that says "for" is not a loop.
        let src = "class A {\n  /**\n   * Client for the owners service.\n   */\n  A() {\n    this.client = RestClient.builder().build();\n    repo.findAll();\n  }\n}\n";
        let f = file("src/main/java/A.java", None, src);
        assert!(query_loops(std::slice::from_ref(&f), &all_changed(&f)).is_empty());
        // A string that mentions a query is not one.
        let src = "for (const id of ids) {\n  log(\"db.query(\" + id + \")\");\n}\n";
        let f = file("src/a.ts", None, src);
        assert!(query_loops(std::slice::from_ref(&f), &all_changed(&f)).is_empty());
    }

    #[test]
    fn lazy_relations_in_a_django_loop_are_found_unless_prefetched() {
        let src = "def names():\n    for order in Order.objects.filter(paid=True):\n        print(order.customer.name)\n";
        let f = file("shop/report.py", None, src);
        let found = query_loops(std::slice::from_ref(&f), &all_changed(&f));
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].kind, CallKind::LazyLoad);
        let src = "def names():\n    for order in Order.objects.select_related('customer').filter(paid=True):\n        print(order.customer.name)\n";
        let f = file("shop/report.py", None, src);
        assert!(query_loops(std::slice::from_ref(&f), &all_changed(&f)).is_empty());
    }

    #[test]
    fn removed_functions_that_are_still_called_are_found() {
        let files = [file(
            "billing/tax.py",
            Some("def compute_tax(amount):\n    return amount * 0.2\n"),
            "def compute_vat(amount):\n    return amount * 0.2\n",
        )];
        let head = vec![
            ("billing/tax.py".to_owned(), files[0].head.clone().unwrap()),
            (
                "billing/invoice.py".to_owned(),
                "from billing.tax import compute_tax\n\ndef total(a):\n    return a + compute_tax(a)\n".to_owned(),
            ),
        ];
        let broken = broken_callers(&files, &head);
        assert_eq!(broken.len(), 1);
        assert_eq!(broken[0].symbol, "compute_tax");
        assert_eq!(broken[0].called_at, ["billing/invoice.py:4"]);
        // Every caller updated: nothing to report.
        let head = vec![
            ("billing/tax.py".to_owned(), files[0].head.clone().unwrap()),
            (
                "billing/invoice.py".to_owned(),
                "def total(a):\n    return a + compute_vat(a)\n".to_owned(),
            ),
        ];
        assert!(broken_callers(&files, &head).is_empty());
    }

    #[test]
    fn a_helper_reimplemented_elsewhere_is_found() {
        let files = [file(
            "src/orders/summary.ts",
            Some("export function summary() {}\n"),
            "export function summary() {}\nexport function formatCurrency(n: number) { return n.toFixed(2); }\n",
        )];
        let head = vec![
            (
                "src/orders/summary.ts".to_owned(),
                files[0].head.clone().unwrap(),
            ),
            (
                "src/utils/money.ts".to_owned(),
                "export const format_currency = (n: number) => n.toFixed(2);\n".to_owned(),
            ),
        ];
        let d = duplicates(&files, &head);
        assert_eq!(d.len(), 1, "{d:?}");
        assert_eq!(d[0].existing, "src/utils/money.ts:1");
        // One-word and framework names are too common to mean anything.
        let files = [file("src/a.ts", None, "export function render() {}\n")];
        let head = vec![(
            "src/b.ts".to_owned(),
            "export function render() {}\n".to_owned(),
        )];
        assert!(duplicates(&files, &head).is_empty());
    }

    /// False alarms found on Saleor, Broadleaf and Magento history.
    #[test]
    fn ordinary_code_in_large_codebases_is_not_a_lead() {
        // Class methods share names across classes by design.
        let files = [file(
            "app/code/Acme/Remote/Model/Config.php",
            Some("<?php\nclass Config {\n}\n"),
            "<?php\nclass Config {\n    public function getCacheConfig() { return []; }\n}\n",
        )];
        let head = vec![
            (
                "app/code/Acme/Remote/Model/Config.php".to_owned(),
                files[0].head.clone().unwrap(),
            ),
            (
                "lib/Framework/Helper/Context.php".to_owned(),
                "<?php\nclass Context {\n    public function getCacheConfig() { return []; }\n}\n"
                    .to_owned(),
            ),
        ];
        assert!(duplicates(&files, &head).is_empty());
        // Unwrapping the EntityManager is not a query.
        let src = "class U {\n  void run(List<String> qs) {\n    for (String q : qs) {\n      em.unwrap(Session.class).setHibernateFlushMode(FlushMode.MANUAL);\n    }\n  }\n}\n";
        let f = file("src/main/java/U.java", None, src);
        assert!(query_loops(std::slice::from_ref(&f), &all_changed(&f)).is_empty());
        // Seeding scripts query per item on purpose.
        let src = "def seed(rows):\n    for r in rows:\n        Product.objects.update_or_create(pk=r.pk)\n";
        let f = file("shop/core/development/random_data.py", None, src);
        assert!(query_loops(std::slice::from_ref(&f), &all_changed(&f)).is_empty());
        // Python 3.12 generics still define the function.
        let files = [file(
            "shop/mutations.py",
            Some("def get_node(pk, model):\n    return model.get(pk)\n"),
            "def get_node[T](pk, model: type[T]) -> T:\n    return model.get(pk)\n",
        )];
        let head = vec![
            (
                "shop/mutations.py".to_owned(),
                files[0].head.clone().unwrap(),
            ),
            (
                "shop/other.py".to_owned(),
                "x = get_node(1, M)\n".to_owned(),
            ),
        ];
        assert!(broken_callers(&files, &head).is_empty());
    }

    #[test]
    fn calls_passing_too_few_arguments_after_a_new_parameter_are_found() {
        let files = [file(
            "billing/tax.py",
            Some("def compute_tax(amount):\n    return amount * 0.2\n"),
            "def compute_tax(amount, region,\n                rate=0.2):\n    return amount * rate\n",
        )];
        let head = vec![
            ("billing/tax.py".to_owned(), files[0].head.clone().unwrap()),
            (
                "billing/invoice.py".to_owned(),
                "def total(a):\n    x = compute_tax(a)\n    y = compute_tax(a, \"EU\")\n    z = compute_tax(a, region=\"EU\")\n    w = compute_tax(*args)\n    return x + y + z + w\n".to_owned(),
            ),
        ];
        let b = signature_breaks(&files, &head);
        assert_eq!(b.len(), 1, "{b:?}");
        assert_eq!(b[0].called_at, ["billing/invoice.py:2"]);
        assert_eq!(b[0].signature.as_deref(), Some("now needs 2 argument(s)"));
        // A new parameter with a default breaks nobody.
        let files = [file(
            "src/tax.ts",
            Some("export function computeTax(amount: number) {\n  return amount;\n}\n"),
            "export function computeTax(amount: number, region = \"EU\") {\n  return amount;\n}\n",
        )];
        let head = vec![("src/a.ts".to_owned(), "computeTax(1);\n".to_owned())];
        assert!(signature_breaks(&files, &head).is_empty());
        let files = [file(
            "src/tax.ts",
            Some("export function computeTax(amount: number) {\n  return amount;\n}\n"),
            "export function computeTax(amount: number, region: string) {\n  return amount;\n}\n",
        )];
        assert_eq!(signature_breaks(&files, &head).len(), 1);
    }

    #[test]
    fn the_map_lists_folders_and_neighbours() {
        let paths: Vec<String> = [
            "src/orders/service.py",
            "src/orders/repository.py",
            "src/utils/money.py",
            "README.md",
        ]
        .map(String::from)
        .to_vec();
        let map = repository_map(&paths, &["src/orders/service.py".to_owned()], 4000);
        assert!(map.contains("src/orders/ 2 files"));
        assert!(map.contains("src/orders/service.py: repository.py"));
        assert!(!map.contains("README"));
    }
}
