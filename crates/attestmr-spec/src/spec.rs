//! The spec of one run, its on-disk form, and freezing at approval.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::contract::InterfaceContract;
use crate::requirement::{Contradiction, FlagRecord, Quarantined, Requirement, SourceDocument};

pub const SCHEMA_VERSION: u32 = 1;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Spec {
    pub schema_version: u32,
    pub run_id: String,
    pub bilingual: bool,
    pub sources: Vec<SourceDocument>,
    pub requirements: Vec<Requirement>,
    pub contract: InterfaceContract,
    pub non_goals: Vec<String>,
    pub contradictions: Vec<Contradiction>,
    pub flags: Vec<FlagRecord>,
    pub quarantined: Vec<Quarantined>,
    pub notes: Vec<String>,
}

#[derive(Debug, thiserror::Error)]
pub enum SpecError {
    #[error("{path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("spec file is corrupt: {0}")]
    Corrupt(String),
    #[error("the spec is frozen (approved as {0}) and can no longer change")]
    Frozen(String),
    #[error("the frozen spec was modified after approval: expected {expected}, found {found}")]
    Tampered { expected: String, found: String },
    #[error("{0}")]
    NotFound(String),
    #[error("{actor} is not allowed to approve specs")]
    NotApprover { actor: String },
    #[error("cannot approve yet: {0}")]
    OpenItems(String),
}

impl Spec {
    /// SHA-256 of the canonical JSON. Field order is fixed by the struct and
    /// maps are ordered, so equal specs hash equally.
    pub fn hash(&self) -> String {
        let bytes = serde_json::to_vec(self).unwrap_or_default();
        hex::encode(Sha256::digest(&bytes))
    }

    pub fn requirement(&self, id: &str) -> Option<&Requirement> {
        self.requirements.iter().find(|r| r.id == id)
    }

    pub fn requirement_mut(&mut self, id: &str) -> Option<&mut Requirement> {
        self.requirements.iter_mut().find(|r| r.id == id)
    }

    pub fn unanswered_questions(&self) -> usize {
        self.requirements
            .iter()
            .map(|r| r.unanswered().count())
            .sum()
    }
}

/// Files of one run's spec: `<data_dir>/spec/<run-id>/`.
#[derive(Debug, Clone)]
pub struct SpecDir {
    root: PathBuf,
}

/// Approval record written next to the frozen spec.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Approval {
    pub spec_hash: String,
    pub approved_by: String,
    pub open_items_accepted: bool,
}

fn io(path: &Path) -> impl FnOnce(std::io::Error) -> SpecError + '_ {
    move |source| SpecError::Io {
        path: path.to_owned(),
        source,
    }
}

impl SpecDir {
    pub fn new(data_dir: &Path, run_id: &str) -> Self {
        Self {
            root: data_dir.join("spec").join(run_id),
        }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn markdown_path(&self) -> PathBuf {
        self.root.join("SPEC.md")
    }

    pub fn json_path(&self) -> PathBuf {
        self.root.join("spec.json")
    }

    /// The run this one follows up (an edited spec); its unchanged tests are reused.
    pub fn parent_path(&self) -> PathBuf {
        self.root.join("parent")
    }

    pub fn parent(&self) -> Option<String> {
        std::fs::read_to_string(self.parent_path())
            .ok()
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
    }

    pub fn set_parent(&self, run: &str) -> std::io::Result<()> {
        std::fs::create_dir_all(&self.root)?;
        std::fs::write(self.parent_path(), run)
    }

    pub fn diff_path(&self) -> PathBuf {
        self.root.join("SPEC_DIFF.md")
    }

    fn approval_path(&self) -> PathBuf {
        self.root.join("approval.json")
    }

    /// Writes spec.json and SPEC.md. Refuses once the spec is frozen.
    pub fn write(&self, spec: &Spec) -> Result<(), SpecError> {
        if let Some(a) = self.approval()? {
            return Err(SpecError::Frozen(a.spec_hash));
        }
        std::fs::create_dir_all(&self.root).map_err(io(&self.root))?;
        let json =
            serde_json::to_vec_pretty(spec).map_err(|e| SpecError::Corrupt(e.to_string()))?;
        let jp = self.json_path();
        std::fs::write(&jp, json).map_err(io(&jp))?;
        let mp = self.markdown_path();
        std::fs::write(&mp, crate::render::render_markdown(spec)).map_err(io(&mp))?;
        Ok(())
    }

    pub fn read(&self) -> Result<Spec, SpecError> {
        let p = self.json_path();
        let bytes = std::fs::read(&p).map_err(|e| match e.kind() {
            std::io::ErrorKind::NotFound => {
                SpecError::NotFound(format!("no spec at {}", p.display()))
            }
            _ => SpecError::Io {
                path: p.clone(),
                source: e,
            },
        })?;
        serde_json::from_slice(&bytes).map_err(|e| SpecError::Corrupt(e.to_string()))
    }

    pub fn approval(&self) -> Result<Option<Approval>, SpecError> {
        let p = self.approval_path();
        match std::fs::read(&p) {
            Ok(bytes) => serde_json::from_slice(&bytes)
                .map(Some)
                .map_err(|e| SpecError::Corrupt(e.to_string())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(SpecError::Io { path: p, source: e }),
        }
    }

    pub fn record_approval(&self, approval: &Approval) -> Result<(), SpecError> {
        let p = self.approval_path();
        let bytes =
            serde_json::to_vec_pretty(approval).map_err(|e| SpecError::Corrupt(e.to_string()))?;
        std::fs::write(&p, bytes).map_err(io(&p))
    }

    /// The approved spec, checked against the hash recorded at approval. Every
    /// later step loads the spec through this.
    pub fn read_frozen(&self) -> Result<(Spec, Approval), SpecError> {
        let approval = self
            .approval()?
            .ok_or_else(|| SpecError::NotFound("the spec has not been approved".into()))?;
        let spec = self.read()?;
        let found = spec.hash();
        if found != approval.spec_hash {
            return Err(SpecError::Tampered {
                expected: approval.spec_hash,
                found,
            });
        }
        Ok((spec, approval))
    }
}

/// Checks whether `actor` may approve and whether open items block approval,
/// then freezes the spec. The caller records the hash in the event log and
/// completes the pipeline step.
pub fn approve(
    dir: &SpecDir,
    actor: &str,
    approvers: &[String],
    accept_open_items: bool,
) -> Result<Approval, SpecError> {
    if !approvers.is_empty() && !approvers.iter().any(|a| a.eq_ignore_ascii_case(actor)) {
        return Err(SpecError::NotApprover {
            actor: actor.to_owned(),
        });
    }
    if let Some(a) = dir.approval()? {
        return Err(SpecError::Frozen(a.spec_hash));
    }
    let spec = dir.read()?;
    let open = spec.unanswered_questions();
    if !accept_open_items && (open > 0 || !spec.contradictions.is_empty()) {
        return Err(SpecError::OpenItems(format!(
            "{open} unanswered question(s) and {} contradiction(s); answer them, or approve with accept-open-items",
            spec.contradictions.len()
        )));
    }
    let approval = Approval {
        spec_hash: spec.hash(),
        approved_by: actor.to_owned(),
        open_items_accepted: accept_open_items,
    };
    dir.record_approval(&approval)?;
    Ok(approval)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::requirement::*;

    pub(crate) fn sample() -> Spec {
        Spec {
            schema_version: SCHEMA_VERSION,
            run_id: "run-1".into(),
            bilingual: true,
            sources: vec![SourceDocument {
                name: "leave.md".into(),
                sha256: "ab".repeat(32),
                language: "bn".into(),
            }],
            requirements: vec![Requirement {
                id: "REQ-001".into(),
                title_en: "Submit leave request".into(),
                title_bn: Some("ছুটির আবেদন".into()),
                statement: "কর্মী ছুটির আবেদন জমা দেবেন।".into(),
                acceptance_criteria: vec![Criterion {
                    given: "an employee".into(),
                    when: "they submit dates and a reason".into(),
                    then: "a pending request is created".into(),
                }],
                priority: Priority::Must,
                source_refs: vec![SourceRef {
                    document: "leave.md".into(),
                    heading: "ছুটি".into(),
                    block: 2,
                }],
                source_language: SourceLanguage::Bn,
                open_questions: vec![OpenQuestion {
                    id: "Q1".into(),
                    text: "Half days?".into(),
                    answer: None,
                }],
            }],
            contract: InterfaceContract::default(),
            non_goals: vec![],
            contradictions: vec![],
            flags: vec![],
            quarantined: vec![],
            notes: vec![],
        }
    }

    #[test]
    fn hash_is_stable_and_content_sensitive() {
        let a = sample();
        assert_eq!(a.hash(), sample().hash());
        let mut b = sample();
        b.requirements[0].statement.push('!');
        assert_ne!(a.hash(), b.hash());
    }

    #[test]
    fn approval_freezes_and_detects_tampering() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = SpecDir::new(tmp.path(), "run-1");
        let mut spec = sample();
        dir.write(&spec).unwrap();

        let err = approve(&dir, "alice", &[], false).unwrap_err();
        assert!(matches!(err, SpecError::OpenItems(_)), "{err}");

        spec.requirements[0].open_questions[0].answer = Some(Answer {
            text: "No".into(),
            by: "alice".into(),
        });
        dir.write(&spec).unwrap();
        let approval = approve(&dir, "alice", &[], false).unwrap();
        assert_eq!(approval.spec_hash, spec.hash());

        assert!(matches!(dir.write(&spec), Err(SpecError::Frozen(_))));
        assert!(matches!(
            approve(&dir, "alice", &[], false),
            Err(SpecError::Frozen(_))
        ));
        assert_eq!(dir.read_frozen().unwrap().0, spec);

        // Editing spec.json by hand after approval is detected.
        let mut edited = spec.clone();
        edited.requirements[0].statement = "changed".into();
        std::fs::write(dir.json_path(), serde_json::to_vec(&edited).unwrap()).unwrap();
        assert!(matches!(dir.read_frozen(), Err(SpecError::Tampered { .. })));
    }

    #[test]
    fn only_listed_approvers_may_approve() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = SpecDir::new(tmp.path(), "run-1");
        dir.write(&sample()).unwrap();
        let approvers = vec!["Alice".to_owned()];
        assert!(matches!(
            approve(&dir, "mallory", &approvers, true),
            Err(SpecError::NotApprover { .. })
        ));
        assert!(approve(&dir, "alice", &approvers, true).is_ok());
    }
}
