//! Repository conventions proposed from recurring dismissal reasons, e.g.
//! "we allow broad except in CLI entry points". A proposal reaches reviewers
//! only after a person approves it with `proofgate conventions review`.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::verdict::{Verdict, VerdictRecord};
use crate::LearnError;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum Status {
    Proposed,
    Approved { by: String },
    Rejected { by: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Convention {
    /// `CONV-` plus a hash of category and normalised reason: stable across refreshes.
    pub id: String,
    pub category: String,
    /// A dismissal reason as a person wrote it.
    pub text: String,
    /// Dismissals that support it.
    pub support: u32,
    /// Findings whose dismissal it came from, for review.
    pub examples: Vec<String>,
    pub status: Status,
}

const STOPWORDS: &[&str] = &[
    "a", "an", "the", "in", "on", "of", "to", "is", "are", "we", "it", "this", "that", "for",
    "and", "or", "be", "here", "our", "its",
];

fn tokens(text: &str) -> BTreeSet<String> {
    text.to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| w.len() > 1 && !STOPWORDS.contains(w))
        .map(String::from)
        .collect()
}

fn jaccard(a: &BTreeSet<String>, b: &BTreeSet<String>) -> f64 {
    let inter = a.intersection(b).count();
    let union = a.union(b).count();
    if union == 0 {
        0.0
    } else {
        inter as f64 / union as f64
    }
}

fn id_for(category: &str, toks: &BTreeSet<String>) -> String {
    let key = format!(
        "{category}:{}",
        toks.iter().cloned().collect::<Vec<_>>().join(" ")
    );
    let h = key.bytes().fold(0xcbf2_9ce4_8422_2325u64, |h, b| {
        (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3)
    });
    format!("CONV-{:08x}", h & 0xffff_ffff)
}

const SIMILAR: f64 = 0.5;

/// Groups similar dismissal reasons per category; groups with at least
/// `min_support` dismissals become proposals.
pub fn propose(verdicts: &[VerdictRecord], min_support: u32) -> Vec<Convention> {
    struct Group {
        toks: BTreeSet<String>,
        texts: BTreeMap<String, u32>,
        findings: Vec<String>,
    }
    let mut groups: BTreeMap<String, Vec<Group>> = BTreeMap::new();
    for v in verdicts.iter().filter(|v| v.verdict == Verdict::Dismissed) {
        let Some(reason) = v
            .dismiss_reason
            .as_deref()
            .map(str::trim)
            .filter(|r| !r.is_empty())
        else {
            continue;
        };
        let toks = tokens(reason);
        if toks.is_empty() {
            continue;
        }
        let list = groups.entry(v.posted.category.clone()).or_default();
        match list.iter_mut().find(|g| jaccard(&g.toks, &toks) >= SIMILAR) {
            Some(g) => {
                *g.texts.entry(reason.to_owned()).or_default() += 1;
                g.findings.push(v.finding.clone());
            }
            None => list.push(Group {
                toks,
                texts: BTreeMap::from([(reason.to_owned(), 1)]),
                findings: vec![v.finding.clone()],
            }),
        }
    }
    let mut out = Vec::new();
    for (category, list) in groups {
        for g in list {
            let support = u32::try_from(g.findings.len()).unwrap_or(u32::MAX);
            if support < min_support {
                continue;
            }
            // The most common wording, ties broken alphabetically for stable output.
            let text = g
                .texts
                .iter()
                .max_by(|a, b| a.1.cmp(b.1).then(b.0.cmp(a.0)))
                .map(|(t, _)| t.clone())
                .unwrap_or_default();
            out.push(Convention {
                id: id_for(&category, &g.toks),
                category: category.clone(),
                text,
                support,
                examples: g.findings,
                status: Status::Proposed,
            });
        }
    }
    out
}

/// Conventions of one repository, kept in the data directory.
pub struct ConventionStore {
    path: PathBuf,
}

impl ConventionStore {
    pub fn new(data_dir: &Path, repo: &Path) -> Self {
        let canonical = repo.canonicalize().unwrap_or_else(|_| repo.to_owned());
        let key = canonical
            .to_string_lossy()
            .bytes()
            .fold(0xcbf2_9ce4_8422_2325u64, |h, b| {
                (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3)
            });
        Self {
            path: data_dir
                .join("learn")
                .join(format!("{key:016x}"))
                .join("conventions.json"),
        }
    }

    pub fn load(&self) -> Result<Vec<Convention>, LearnError> {
        match std::fs::read_to_string(&self.path) {
            Ok(t) => serde_json::from_str(&t)
                .map_err(|e| LearnError::Other(format!("{}: {e}", self.path.display()))),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
            Err(e) => Err(LearnError::Other(e.to_string())),
        }
    }

    fn save(&self, all: &[Convention]) -> Result<(), LearnError> {
        if let Some(dir) = self.path.parent() {
            std::fs::create_dir_all(dir).map_err(|e| LearnError::Other(e.to_string()))?;
        }
        let text =
            serde_json::to_string_pretty(all).map_err(|e| LearnError::Other(e.to_string()))?;
        std::fs::write(&self.path, text).map_err(|e| LearnError::Other(e.to_string()))
    }

    /// Merges fresh proposals in. Decisions already taken are kept; only support grows.
    pub fn refresh(&self, proposals: Vec<Convention>) -> Result<Vec<Convention>, LearnError> {
        let mut all = self.load()?;
        for p in proposals {
            match all.iter_mut().find(|c| c.id == p.id) {
                Some(c) => {
                    c.support = p.support;
                    c.examples = p.examples;
                }
                None => all.push(p),
            }
        }
        self.save(&all)?;
        Ok(all)
    }

    pub fn decide(&self, id: &str, approve: bool, by: &str) -> Result<Convention, LearnError> {
        let mut all = self.load()?;
        let c = all
            .iter_mut()
            .find(|c| c.id == id)
            .ok_or_else(|| LearnError::Other(format!("no convention {id}")))?;
        c.status = if approve {
            Status::Approved { by: by.to_owned() }
        } else {
            Status::Rejected { by: by.to_owned() }
        };
        let out = c.clone();
        self.save(&all)?;
        Ok(out)
    }

    /// What reviewers are told: approved conventions only.
    pub fn active(&self) -> Result<Vec<String>, LearnError> {
        Ok(self
            .load()?
            .into_iter()
            .filter(|c| matches!(c.status, Status::Approved { .. }))
            .map(|c| format!("[{}] {}", c.category, c.text))
            .collect())
    }
}
