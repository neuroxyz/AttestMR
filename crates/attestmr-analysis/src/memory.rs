//! Incident memory: postmortems, bug-fix commits and closed bug issues,
//! searchable with BM25 (tantivy) by text, symbol names and file paths. No
//! external service is needed. Optional embeddings, computed elsewhere and
//! stored next to the index, add semantic matches: an incident about "double
//! charge on retry" can then surface for a change to `retry_payment` that
//! shares no words with it. Matches are shown to reviewers as history notes;
//! history raises attention but never replaces proof.

use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use regex::Regex;
use serde::{Deserialize, Serialize};
use tantivy::collector::TopDocs;
use tantivy::query::QueryParser;
use tantivy::schema::{Field, Schema, Value, STORED, STRING, TEXT};
use tantivy::{doc, Index, IndexWriter, TantivyDocument};

use crate::diff::git;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MemoryKind {
    Postmortem,
    BugFix,
    Issue,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryDoc {
    /// INC-142, a commit sha, or an issue reference.
    pub id: String,
    pub kind: MemoryKind,
    pub title: String,
    pub body: String,
    pub files: Vec<String>,
    pub url: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HistoryNote {
    pub id: String,
    pub kind: MemoryKind,
    pub title: String,
    pub snippet: String,
    pub url: Option<String>,
    pub score: f32,
    /// The changed symbol or file that found it.
    pub matched: String,
    /// Commits that fixed this incident (their message names it).
    pub related: Vec<String>,
}

#[derive(Debug, thiserror::Error)]
pub enum MemoryError {
    #[error("index error: {0}")]
    Index(#[from] tantivy::TantivyError),
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("query error: {0}")]
    Query(#[from] tantivy::query::QueryParserError),
}

/// Closed bug or incident issues from a forge; implemented by the forge client.
pub trait IssueSource {
    fn closed_bug_issues(&self) -> Vec<MemoryDoc>;
}

static INC_ID: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"(?i)\b(INC|INCIDENT)-?(\d+)\b").ok());
static PATH_LIKE: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"[A-Za-z0-9_.-]+(?:/[A-Za-z0-9_.-]+)+\.[A-Za-z0-9]{1,5}").ok());
static IDENT: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"[A-Za-z_][A-Za-z0-9_]{2,}").ok());

/// Identifiers with `_` and camelCase split too, so `charge_card` also finds `charge`.
fn symbol_terms(text: &str) -> String {
    let mut out = Vec::new();
    for m in IDENT.as_ref().into_iter().flat_map(|re| re.find_iter(text)) {
        let id = m.as_str();
        out.push(id.to_lowercase());
        let mut cur = String::new();
        for c in id.chars() {
            if c == '_' || (c.is_uppercase() && !cur.is_empty()) {
                if cur.len() > 2 {
                    out.push(cur.to_lowercase());
                }
                cur.clear();
            }
            if c != '_' {
                cur.push(c);
            }
        }
        if cur.len() > 2 && cur.len() < id.len() {
            out.push(cur.to_lowercase());
        }
    }
    out.join(" ")
}

/// Postmortems from the configured folders (Markdown and text files).
pub fn postmortems(repo: &Path, dirs: &[String]) -> Vec<MemoryDoc> {
    let mut out = Vec::new();
    for d in dirs {
        let Ok(entries) = std::fs::read_dir(repo.join(d)) else {
            continue;
        };
        for e in entries.flatten() {
            let p = e.path();
            let ext = p.extension().and_then(|x| x.to_str()).unwrap_or("");
            if !matches!(ext, "md" | "markdown" | "txt") {
                continue;
            }
            let Ok(text) = std::fs::read_to_string(&p) else {
                continue;
            };
            let name = p
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("")
                .to_owned();
            let title = text
                .lines()
                .find(|l| l.trim_start().starts_with('#'))
                .map(|l| l.trim_start_matches('#').trim().to_owned())
                .unwrap_or_else(|| name.clone());
            let id = INC_ID
                .as_ref()
                .and_then(|re| re.captures(&name).or_else(|| re.captures(&title)))
                .map(|c| format!("INC-{}", &c[2]))
                .unwrap_or_else(|| format!("PM:{name}"));
            // Paths a write-up mentions are the files it is about.
            let mut files: Vec<String> = PATH_LIKE
                .as_ref()
                .into_iter()
                .flat_map(|re| re.find_iter(&text))
                .map(|m| m.as_str().to_owned())
                .collect();
            files.sort();
            files.dedup();
            out.push(MemoryDoc {
                id,
                kind: MemoryKind::Postmortem,
                title,
                body: text,
                files,
                url: Some(format!("{d}/{name}")),
            });
        }
    }
    out
}

/// Bug-fix commits on `head`: subject, body and diff hunks.
pub fn bug_fix_commits(repo: &Path, head: &str, limit: usize) -> Vec<MemoryDoc> {
    let log = git(
        repo,
        &[
            "log",
            &format!("-n{}", limit * 4),
            "--format=%H%x1f%s%x1f%b%x1e",
            head,
        ],
    )
    .unwrap_or_default();
    let mut out = Vec::new();
    for rec in log.split('\u{1e}') {
        let mut parts = rec.trim().split('\u{1f}');
        let (Some(sha), Some(subject)) = (parts.next(), parts.next()) else {
            continue;
        };
        let body = parts.next().unwrap_or("");
        let l = subject.to_ascii_lowercase();
        let is_fix = l.starts_with("fix")
            || l.contains("bug")
            || l.contains("hotfix")
            || l.contains("regression")
            || INC_ID.as_ref().is_some_and(|re| re.is_match(subject));
        if !is_fix || sha.is_empty() {
            continue;
        }
        let diff = git(repo, &["show", "--format=", "-U1", "--no-color", sha]).unwrap_or_default();
        let files = git(repo, &["show", "--format=", "--name-only", sha])
            .unwrap_or_default()
            .lines()
            .map(String::from)
            .collect();
        let short: String = diff.chars().take(8000).collect();
        out.push(MemoryDoc {
            id: sha.chars().take(12).collect(),
            kind: MemoryKind::BugFix,
            title: subject.to_owned(),
            body: format!("{subject}\n{body}\n{short}"),
            files,
            url: None,
        });
        if out.len() >= limit {
            break;
        }
    }
    out
}

struct Fields {
    id: Field,
    kind: Field,
    title: Field,
    body: Field,
    symbols: Field,
    files: Field,
    url: Field,
}

fn schema() -> (Schema, Fields) {
    let mut b = Schema::builder();
    let f = Fields {
        id: b.add_text_field("id", STRING | STORED),
        kind: b.add_text_field("kind", STRING | STORED),
        title: b.add_text_field("title", TEXT | STORED),
        body: b.add_text_field("body", TEXT | STORED),
        symbols: b.add_text_field("symbols", TEXT),
        files: b.add_text_field("files", TEXT | STORED),
        url: b.add_text_field("url", STORED),
    };
    (b.build(), f)
}

pub struct Memory {
    index: Index,
    fields: Fields,
}

impl Memory {
    pub fn dir(data_dir: &Path, repo: &Path) -> PathBuf {
        let canonical = repo.canonicalize().unwrap_or_else(|_| repo.to_owned());
        let key: String = canonical
            .to_string_lossy()
            .bytes()
            .fold(0xcbf29ce484222325u64, |h, b| {
                (h ^ u64::from(b)).wrapping_mul(0x100000001b3)
            })
            .to_string();
        data_dir.join("memory").join(key)
    }

    /// Rebuilds the index at `dir` from scratch.
    pub fn rebuild(dir: &Path, docs: &[MemoryDoc]) -> Result<Self, MemoryError> {
        if dir.exists() {
            std::fs::remove_dir_all(dir)?;
        }
        std::fs::create_dir_all(dir)?;
        let (schema, fields) = schema();
        let index = Index::create_in_dir(dir, schema)?;
        let mut writer: IndexWriter = index.writer(50_000_000)?;
        for d in docs {
            let kind = serde_json::to_value(d.kind)
                .ok()
                .and_then(|v| v.as_str().map(String::from))
                .unwrap_or_default();
            writer.add_document(doc!(
                fields.id => d.id.clone(),
                fields.kind => kind,
                fields.title => d.title.clone(),
                fields.body => d.body.clone(),
                fields.symbols => symbol_terms(&format!("{} {}", d.title, d.body)),
                fields.files => d.files.join(" "),
                fields.url => d.url.clone().unwrap_or_default(),
            ))?;
        }
        writer.commit()?;
        Ok(Self { index, fields })
    }

    pub fn open(dir: &Path) -> Result<Self, MemoryError> {
        let index = Index::open_in_dir(dir)?;
        Ok(Self {
            index,
            fields: schema().1,
        })
    }

    /// Top matches for each changed symbol and file, best first, de-duplicated.
    pub fn notes(
        &self,
        symbols: &[String],
        files: &[String],
        limit: usize,
    ) -> Result<Vec<HistoryNote>, MemoryError> {
        let reader = self.index.reader()?;
        let searcher = reader.searcher();
        let f = &self.fields;
        let parser = QueryParser::for_index(&self.index, vec![f.symbols, f.title, f.body, f.files]);
        let mut out: Vec<HistoryNote> = Vec::new();
        let queries = symbols.iter().map(|s| (s.clone(), symbol_terms(s))).chain(
            files
                .iter()
                .map(|p| (p.clone(), p.replace(['/', '.', '-', '_'], " "))),
        );
        for (matched, terms) in queries {
            // Only identifier characters reach the query language.
            let clean: String = terms
                .chars()
                .map(|c| {
                    if c.is_alphanumeric() || c == ' ' {
                        c
                    } else {
                        ' '
                    }
                })
                .collect();
            if clean.trim().is_empty() {
                continue;
            }
            let (query, _) = parser.parse_query_lenient(&clean);
            for (raw, addr) in searcher.search(&query, &TopDocs::with_limit(3).order_by_score())? {
                let d: TantivyDocument = searcher.doc(addr)?;
                let text = |field: Field| {
                    d.get_first(field)
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_owned()
                };
                let id = text(f.id);
                let kind: MemoryKind = serde_json::from_value(serde_json::json!(text(f.kind)))
                    .unwrap_or(MemoryKind::BugFix);
                // Written-up incidents explain impact and cause; a raw commit rarely
                // does, so equally good text matches favour the write-up.
                let score = if kind == MemoryKind::BugFix {
                    raw
                } else {
                    raw * 1.5
                };
                // A document found by several changed symbols or files is more relevant.
                if let Some(existing) = out.iter_mut().find(|n| n.id == id) {
                    existing.score += score;
                    continue;
                }
                let body = text(f.body);
                let snippet = body
                    .lines()
                    .filter(|l| !l.trim().is_empty())
                    .take(4)
                    .collect::<Vec<_>>()
                    .join(" ")
                    .chars()
                    .take(300)
                    .collect();
                let url = Some(text(f.url)).filter(|u| !u.is_empty());
                out.push(HistoryNote {
                    id,
                    kind,
                    title: text(f.title),
                    snippet,
                    url,
                    score,
                    matched: matched.clone(),
                    related: Vec::new(),
                });
            }
        }
        // A fix commit that names an incident found here is part of that incident.
        let mut merged: Vec<HistoryNote> = Vec::new();
        let incidents: Vec<String> = out
            .iter()
            .filter(|n| n.kind != MemoryKind::BugFix)
            .map(|n| n.id.clone())
            .collect();
        let (fixes, others): (Vec<HistoryNote>, Vec<HistoryNote>) =
            out.into_iter().partition(|n| n.kind == MemoryKind::BugFix);
        merged.extend(others);
        for fix in fixes {
            let cited = INC_ID
                .as_ref()
                .and_then(|re| re.captures(&fix.title))
                .map(|c| format!("INC-{}", &c[2]))
                .filter(|id| incidents.contains(id));
            match cited.and_then(|id| merged.iter_mut().find(|n| n.id == id)) {
                Some(incident) => {
                    incident.score += fix.score;
                    incident.related.push(fix.id);
                }
                None => merged.push(fix),
            }
        }
        merged.sort_by(|a, b| b.score.total_cmp(&a.score));
        merged.truncate(limit);
        Ok(merged)
    }
}

/// Embeddings of the indexed documents, for one model.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Vectors {
    pub model: String,
    pub ids: Vec<String>,
    pub vectors: Vec<Vec<f32>>,
}

const VECTORS_FILE: &str = "vectors.json";

/// What gets embedded for a document: its title, opening text and files.
pub fn embedding_text(d: &MemoryDoc) -> String {
    let body: String = d.body.chars().take(2000).collect();
    format!("{}\n{}\nfiles: {}", d.title, body, d.files.join(", "))
}

/// Query text for a change: the changed symbols and files.
pub fn change_query(symbols: &[String], files: &[String]) -> String {
    format!(
        "changed functions: {}\nchanged files: {}",
        symbols.join(", "),
        files.join(", ")
    )
}

fn cosine(a: &[f32], b: &[f32]) -> f32 {
    if a.len() != b.len() || a.is_empty() {
        return 0.0;
    }
    let (mut dot, mut na, mut nb) = (0.0f32, 0.0f32, 0.0f32);
    for (x, y) in a.iter().zip(b) {
        dot += x * y;
        na += x * x;
        nb += y * y;
    }
    if na == 0.0 || nb == 0.0 {
        0.0
    } else {
        dot / (na.sqrt() * nb.sqrt())
    }
}

/// Reciprocal-rank fusion constant: dampens the lead of the very first ranks.
const RRF_K: f32 = 60.0;
/// Below this cosine similarity a semantic match is noise.
const MIN_SIMILARITY: f32 = 0.3;
/// Unrelated texts still score well above zero with most embedding models
/// (around 0.5 with some), so only matches close to the best one count.
const SIMILARITY_MARGIN: f32 = 0.05;

impl Memory {
    pub fn save_vectors(dir: &Path, v: &Vectors) -> Result<(), MemoryError> {
        let text = serde_json::to_string(v).map_err(|e| std::io::Error::other(e.to_string()))?;
        std::fs::write(dir.join(VECTORS_FILE), text)?;
        Ok(())
    }

    /// The stored embeddings, if they were made with `model`.
    pub fn load_vectors(dir: &Path, model: &str) -> Option<Vectors> {
        let text = std::fs::read_to_string(dir.join(VECTORS_FILE)).ok()?;
        let v: Vectors = serde_json::from_str(&text).ok()?;
        (v.model == model && v.ids.len() == v.vectors.len()).then_some(v)
    }

    fn note_by_id(
        &self,
        id: &str,
        score: f32,
        matched: &str,
    ) -> Result<Option<HistoryNote>, MemoryError> {
        let searcher = self.index.reader()?.searcher();
        let f = &self.fields;
        let term = tantivy::Term::from_field_text(f.id, id);
        let query = tantivy::query::TermQuery::new(term, tantivy::schema::IndexRecordOption::Basic);
        let Some((_, addr)) = searcher
            .search(&query, &TopDocs::with_limit(1).order_by_score())?
            .into_iter()
            .next()
        else {
            return Ok(None);
        };
        let d: TantivyDocument = searcher.doc(addr)?;
        let text = |field: Field| {
            d.get_first(field)
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_owned()
        };
        let body = text(f.body);
        Ok(Some(HistoryNote {
            id: id.to_owned(),
            kind: serde_json::from_value(serde_json::json!(text(f.kind)))
                .unwrap_or(MemoryKind::BugFix),
            title: text(f.title),
            snippet: body
                .lines()
                .filter(|l| !l.trim().is_empty())
                .take(4)
                .collect::<Vec<_>>()
                .join(" ")
                .chars()
                .take(300)
                .collect(),
            url: Some(text(f.url)).filter(|u| !u.is_empty()),
            score,
            matched: matched.to_owned(),
            related: Vec::new(),
        }))
    }

    /// Keyword notes fused with the documents nearest to `query` by
    /// reciprocal rank, so a document either search ranks well comes first.
    /// Without vectors this is `notes`.
    pub fn hybrid_notes(
        &self,
        symbols: &[String],
        files: &[String],
        limit: usize,
        semantic: Option<(&Vectors, &[f32])>,
    ) -> Result<Vec<HistoryNote>, MemoryError> {
        let keyword = self.notes(symbols, files, limit * 2)?;
        let Some((vectors, query)) = semantic else {
            let mut k = keyword;
            k.truncate(limit);
            return Ok(k);
        };
        let mut near: Vec<(f32, &String)> = vectors
            .ids
            .iter()
            .zip(&vectors.vectors)
            .map(|(id, v)| (cosine(query, v), id))
            .filter(|(sim, _)| *sim >= MIN_SIMILARITY)
            .collect();
        near.sort_by(|a, b| b.0.total_cmp(&a.0));
        let best = near.first().map_or(0.0, |n| n.0);
        near.retain(|(sim, _)| *sim >= best - SIMILARITY_MARGIN);
        near.truncate(limit * 2);
        let mut fused: Vec<HistoryNote> = Vec::new();
        for (rank, mut n) in keyword.into_iter().enumerate() {
            n.score = 1.0 / (RRF_K + rank as f32 + 1.0);
            fused.push(n);
        }
        for (rank, (sim, id)) in near.into_iter().enumerate() {
            let rrf = 1.0 / (RRF_K + rank as f32 + 1.0);
            // Fix commits folded into an incident count for the incident.
            if let Some(n) = fused
                .iter_mut()
                .find(|n| &n.id == id || n.related.contains(id))
            {
                n.score += rrf;
            } else if let Some(n) =
                self.note_by_id(id, rrf, &format!("similar to the change ({sim:.2})"))?
            {
                fused.push(n);
            }
        }
        fused.sort_by(|a, b| b.score.total_cmp(&a.score));
        fused.truncate(limit);
        Ok(fused)
    }
}

/// Postmortems, bug-fix commits and issues for one repository.
pub fn collect_docs(
    repo: &Path,
    head: &str,
    dirs: &[String],
    max_commits: usize,
    issues: Option<&dyn IssueSource>,
) -> Vec<MemoryDoc> {
    let mut docs = postmortems(repo, dirs);
    docs.extend(bug_fix_commits(repo, head, max_commits));
    if let Some(src) = issues {
        docs.extend(src.closed_bug_issues());
    }
    docs
}

/// Indexes postmortems, bug-fix commits and any issue source.
pub fn index_repo(
    data_dir: &Path,
    repo: &Path,
    head: &str,
    dirs: &[String],
    max_commits: usize,
    issues: Option<&dyn IssueSource>,
) -> Result<(Memory, usize), MemoryError> {
    let docs = collect_docs(repo, head, dirs, max_commits, issues);
    let n = docs.len();
    Ok((Memory::rebuild(&Memory::dir(data_dir, repo), &docs)?, n))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identifiers_are_split_for_search() {
        let t = symbol_terms("chargeCard apply_discount");
        assert!(
            t.contains("chargecard")
                && t.contains("charge")
                && t.contains("card")
                && t.contains("apply_discount")
                && t.contains("discount"),
            "{t}"
        );
    }
}
