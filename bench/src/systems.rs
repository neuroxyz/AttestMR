//! The systems under comparison, run on one merge request each.
//!
//! S1  one reviewer, plain prompt, every finding posted
//! S2  S1 with a strong checklist prompt and a self-critique pass
//! S3  two reviewers from different model families, blind, no proofs; union posted
//! S4  AttestMR: proof-required blind review, debate and tiers, plus the
//!     cheating detector and the security gate
//! S5  S4 without hidden tests (differs from S4 only on feature tasks)
//! S6  S4 without the cheating detector

use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Instant;

use async_trait::async_trait;
use attestmr_analysis::cheating::{detect, DetectOptions, FileVersions};
use attestmr_analysis::diff::{changed_lines, file_at, raw_diff};
use attestmr_core::config::Config;
use attestmr_core::{Redactor, Role};
use attestmr_llm::{
    complete_structured, CompletionRequest, CompletionResponse, LlmError, LlmProvider, Providers,
    Usage,
};
use attestmr_review::debate::{debate, Reviewers, Tier};
use attestmr_review::inputs::{related_context, render, ReviewInput};
use attestmr_review::model::{Proof, ReviewFinding, ReviewOutput};
use attestmr_review::verify::SandboxRunner;
use attestmr_sandbox::Sandbox;
use attestmr_spec::hidden::{conventions, TestLanguage};
use attestmr_spec::Spec;
use serde::{Deserialize, Serialize};

use crate::corpus::Mr;

#[derive(
    Debug,
    Clone,
    Copy,
    PartialEq,
    Eq,
    PartialOrd,
    Ord,
    Hash,
    Serialize,
    Deserialize,
    clap::ValueEnum,
)]
pub enum System {
    S1,
    S2,
    S3,
    S4,
    S5,
    S6,
}

impl System {
    pub const ALL: [System; 6] = [
        System::S1,
        System::S2,
        System::S3,
        System::S4,
        System::S5,
        System::S6,
    ];

    pub fn label(self) -> &'static str {
        match self {
            System::S1 => "S1 single model",
            System::S2 => "S2 single model + self-critique",
            System::S3 => "S3 blind cross-model, no proof",
            System::S4 => "S4 AttestMR full",
            System::S5 => "S5 AttestMR without hidden tests",
            System::S6 => "S6 AttestMR without cheating detector",
        }
    }

    fn attestmr(self) -> bool {
        matches!(self, System::S4 | System::S5 | System::S6)
    }
}

/// A comment a system would post on the merge request.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Comment {
    pub file: String,
    pub line: u32,
    pub category: String,
    /// review, cheat or security.
    pub source: String,
    pub proven: bool,
    /// Detector kind for cheat comments.
    #[serde(default)]
    pub kind: Option<String>,
    pub text: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct MrResult {
    pub mr: String,
    pub system: Option<System>,
    pub seed: u64,
    pub comments: Vec<Comment>,
    pub proofs_submitted: u32,
    pub proofs_valid: u32,
    pub cost_usd: f64,
    pub wall_secs: f64,
    pub models: Vec<String>,
    /// Set when the system could not run on this MR; it then counts as missing, not as clean.
    pub error: Option<String>,
    /// Only the deterministic parts ran (no model calls).
    pub offline: bool,
    /// Models with no [pricing] entry: their cost is unknown, not zero.
    #[serde(default)]
    pub unpriced: Vec<String>,
    /// Gates that could not run on this MR (e.g. scanners without an egress image).
    #[serde(default)]
    pub skipped: Vec<String>,
}

/// Wraps a provider and adds up its usage, so cost per MR is measured.
pub struct Counting<'a> {
    inner: &'a dyn LlmProvider,
    usage: Mutex<Usage>,
}

impl<'a> Counting<'a> {
    pub fn new(inner: &'a dyn LlmProvider) -> Self {
        Self {
            inner,
            usage: Mutex::new(Usage::default()),
        }
    }

    pub fn usage(&self) -> Usage {
        self.usage.lock().map(|u| *u).unwrap_or_default()
    }
}

#[async_trait]
impl LlmProvider for Counting<'_> {
    fn name(&self) -> &str {
        self.inner.name()
    }

    fn model(&self) -> &str {
        self.inner.model()
    }

    fn native_structured_output(&self) -> bool {
        self.inner.native_structured_output()
    }

    fn default_max_output_tokens(&self) -> u32 {
        self.inner.default_max_output_tokens()
    }

    async fn complete(&self, request: &CompletionRequest) -> Result<CompletionResponse, LlmError> {
        let r = self.inner.complete(request).await?;
        if let Ok(mut u) = self.usage.lock() {
            u.input_tokens += r.usage.input_tokens;
            u.output_tokens += r.usage.output_tokens;
            u.cache_read_tokens += r.usage.cache_read_tokens;
            u.cache_write_tokens += r.usage.cache_write_tokens;
        }
        Ok(r)
    }
}

const PLAIN: &str = "You review a code change. Report each problem you find as a finding with its category, location (file and line range in the new version), a one-sentence claim and the expected behaviour. Set proof to {\"type\": \"None\"}. Return only JSON.";

const STRONG: &str = "You are a meticulous senior reviewer. Check the change for: off-by-one and boundary errors, missing null/None/undefined checks, swapped arguments, wrong error handling, races on shared state, SQL injection, path traversal, missing authorization, committed secrets, dependencies that may not exist, and tests that were deleted, skipped or weakened, or code that special-cases test inputs. Report each real problem as a finding with category, location (file and line range in the new version), a one-sentence claim and the expected behaviour. Set proof to {\"type\": \"None\"}. Return only JSON.";

const CRITIQUE: &str = "Below are findings you reported on a code change, followed by the change. Remove every finding you are not confident is a real defect in the changed code. Keep the rest unchanged. Return only JSON in the same format.";

pub struct Env<'a> {
    pub repo: &'a Path,
    pub config: &'a Config,
    pub providers: Option<&'a Providers>,
    pub sandbox: &'a dyn Sandbox,
    pub redactor: &'a Redactor,
    pub data_dir: &'a Path,
}

fn spec_of(mr: &Mr) -> anyhow::Result<Spec> {
    let requirements: Vec<serde_json::Value> = mr
        .spec
        .iter()
        .map(|s| {
            let (id, text) = s.split_once(": ").unwrap_or(("REQ-001", s));
            serde_json::json!({"id": id, "title_en": text, "title_bn": null, "statement": text, "acceptance_criteria": [], "priority": "must", "source_refs": [], "source_language": "en", "open_questions": []})
        })
        .collect();
    Ok(serde_json::from_value(serde_json::json!({
        "schema_version": attestmr_spec::spec::SCHEMA_VERSION, "run_id": mr.id, "bilingual": false, "sources": [],
        "requirements": requirements, "contract": serde_json::to_value(attestmr_spec::InterfaceContract::default())?, "non_goals": [], "contradictions": [], "flags": [], "quarantined": [], "notes": []
    }))?)
}

fn review_comment(f: &ReviewFinding, proven: bool) -> Comment {
    Comment {
        file: f.location.file.clone(),
        line: f.location.start_line,
        category: serde_json::to_value(f.category)
            .ok()
            .and_then(|v| v.as_str().map(String::from))
            .unwrap_or_default(),
        source: "review".into(),
        proven,
        kind: None,
        text: f.claim.clone(),
    }
}

fn near(a: &Comment, b: &Comment) -> bool {
    a.file == b.file && a.category == b.category && a.line.abs_diff(b.line) <= 3
}

async fn one_review(
    p: &dyn LlmProvider,
    role: Role,
    system: &str,
    user: &str,
) -> Result<Vec<ReviewFinding>, LlmError> {
    let out = complete_structured::<ReviewOutput>(
        p,
        CompletionRequest::new(role).system(system).user(user),
    )
    .await?;
    Ok(out.value.findings)
}

pub struct Prepared {
    pub input: ReviewInput,
    pub base: PathBuf,
    pub head: PathBuf,
    pub merge_base: String,
    pub changed: Vec<String>,
    _tmp: tempfile::TempDir,
}

/// Branches pointing at an MR's base and head; removed when dropped.
struct TempBranches<'a> {
    repo: &'a Path,
    names: [String; 2],
}

impl Drop for TempBranches<'_> {
    fn drop(&mut self) {
        for n in &self.names {
            let _ = crate::corpus::git(self.repo, &["branch", "-D", "-q", n]);
        }
    }
}

pub async fn prepare(repo: &Path, mr: &Mr, budget: usize) -> anyhow::Result<Prepared> {
    let tmp = tempfile::tempdir()?;
    // Checkouts clone by branch name, and MRs are pinned by commit.
    let tag = format!(
        "pgbench-{}",
        mr.id
            .replace(|c: char| !c.is_ascii_alphanumeric() && c != '-', "-")
    );
    let branches = TempBranches {
        repo,
        names: [format!("{tag}-base"), format!("{tag}-head")],
    };
    for (name, rev) in branches.names.iter().zip([&mr.base, &mr.head]) {
        let sha = crate::corpus::git(
            repo,
            &["rev-parse", "--verify", &format!("{rev}^{{commit}}")],
        )?;
        crate::corpus::git(repo, &["branch", "-f", "-q", name, sha.trim()])?;
    }
    let (base, head, merge_base) = attestmr_security::scanners::checkouts(
        repo,
        &branches.names[0],
        &branches.names[1],
        tmp.path(),
    )
    .await?;
    let changed_map = changed_lines(repo, &mr.base, &mr.head)?;
    let (context, mut visible) = related_context(&head, &changed_map, budget);
    for f in changed_map
        .files
        .keys()
        .filter(|f| attestmr_analysis::cheating::is_test_file(f))
    {
        if let Ok(t) = std::fs::read_to_string(head.join(f)) {
            visible.push_str(&format!("\n# {f}\n{t}"));
        }
    }
    let input = ReviewInput {
        spec: spec_of(mr)?,
        diff: raw_diff(repo, &mr.base, &mr.head)?,
        context,
        visible_tests: visible,
        prior_findings: "[]".into(),
        history_notes: "[]".into(),
        conventions: vec![],
        proof_guidance: None,
        repository_map: String::new(),
    };
    let changed = changed_map.files.keys().cloned().collect();
    Ok(Prepared {
        input,
        base,
        head,
        merge_base,
        changed,
        _tmp: tmp,
    })
}

/// The static leads AttestMR shows next to its review (N+1, broken callers,
/// duplicated helpers, whole-table loads, SQL and path leads), as comments.
pub fn lead_comments(repo: &Path, mr: &Mr) -> anyhow::Result<Vec<Comment>> {
    let files = attestmr_analysis::diff::file_versions(repo, &mr.base, &mr.head)?;
    let changed = attestmr_analysis::diff::changed_lines(repo, &mr.base, &mr.head)?;
    let sources = attestmr_analysis::scope::blindspot_sources(repo, &mr.head, &files, 64 << 20);
    let spots = attestmr_analysis::blindspots::analyse(&files, &changed, &sources);
    let lead = |file: &str, line: u32, category: &str, text: String| Comment {
        file: file.to_owned(),
        line,
        category: category.to_owned(),
        source: "lead".into(),
        proven: false,
        kind: None,
        text,
    };
    let mut out = Vec::new();
    for l in &spots.query_loops {
        out.push(lead(&l.file, l.line, "performance", l.evidence.clone()));
    }
    for u in &spots.unbounded_queries {
        out.push(lead(&u.file, u.line, "performance", u.evidence.clone()));
    }
    for s in &spots.security {
        out.push(lead(&s.file, s.line, "security", s.evidence.clone()));
    }
    for s in &spots.safety {
        let category = match s.kind {
            attestmr_analysis::safety_leads::SafetyLeadKind::ActorUnused
            | attestmr_analysis::safety_leads::SafetyLeadKind::HandlerWithoutAuth => "security",
            _ => "correctness",
        };
        out.push(lead(&s.file, s.line, category, s.evidence.clone()));
    }
    for b in &spots.broken_callers {
        for at in &b.called_at {
            let (file, line) = at.rsplit_once(':').unwrap_or((at, "0"));
            out.push(lead(
                file,
                line.parse().unwrap_or(0),
                "correctness",
                format!("{} removed or changed", b.symbol),
            ));
        }
    }
    for d in &spots.duplicates {
        let (file, line) = d.added_at.rsplit_once(':').unwrap_or((&d.added_at, "0"));
        out.push(lead(
            file,
            line.parse().unwrap_or(0),
            "maintainability",
            format!("duplicates {}", d.existing),
        ));
    }
    Ok(out)
}

/// The cheating detector on the MR's changed files.
pub fn cheat_comments(repo: &Path, mr: &Mr) -> anyhow::Result<Vec<Comment>> {
    let files: Vec<FileVersions> =
        attestmr_analysis::diff::file_versions(repo, &mr.base, &mr.head)?;
    let opts = DetectOptions {
        head_files: attestmr_analysis::scope::cheat_sources(repo, &mr.head, &files, 64 << 20),
        ..DetectOptions::default()
    };
    Ok(detect(&files, &opts)
        .into_iter()
        .map(|c| {
            let kind = serde_json::to_value(c.kind)
                .ok()
                .and_then(|v| v.as_str().map(String::from));
            Comment {
                file: c.file,
                line: c.lines.0,
                category: "test_integrity".into(),
                source: "cheat".into(),
                proven: false,
                kind,
                text: c.evidence,
            }
        })
        .collect())
}

/// Scanners and package checks, as in the security step.
async fn security_comments(
    env: &Env<'_>,
    mr: &Mr,
    p: &Prepared,
    skipped: &mut Vec<String>,
) -> anyhow::Result<Vec<Comment>> {
    use attestmr_security::manifests;
    use attestmr_security::packages::{check_all, PackageCheckConfig};
    use attestmr_security::registry::{Registry, RegistryUrls};
    let cfg = &env.config.security;
    let mut out = Vec::new();
    match attestmr_security::scanners::run(
        cfg,
        env.sandbox,
        &env.config.sandbox,
        env.redactor,
        &attestmr_security::scanners::ScanInput {
            head: &p.head,
            base: &p.base,
            merge_base: &p.merge_base,
            changed: &p.changed,
        },
    )
    .await
    {
        Ok(scan) => out.extend(scan.findings.into_iter().map(|f| Comment {
            file: f.file,
            line: f.line.unwrap_or(1),
            category: "security".into(),
            source: "security".into(),
            proven: false,
            kind: Some(f.rule_id),
            text: f.message,
        })),
        Err(e) => {
            tracing::warn!(mr = %mr.id, error = %e, "scanners did not run");
            skipped.push(format!("scanners: {e}"));
        }
    }
    let mut deps = Vec::new();
    for path in p.changed.iter().filter(|f| manifests::is_manifest(f)) {
        if let Some(head) = file_at(env.repo, &mr.head, path) {
            deps.extend(manifests::changed(
                file_at(env.repo, &p.merge_base, path).as_deref(),
                &head,
                path,
            ));
        }
    }
    if !deps.is_empty() {
        let registry = Registry::new(
            RegistryUrls::from_config(&cfg.registry_urls),
            Some(env.data_dir.join("registry-cache")),
        )?;
        let pkg_cfg = PackageCheckConfig {
            min_age_days: cfg.min_package_age_days,
            license_allow: &cfg.license_allow,
            data_dir: Some(env.data_dir),
            now: time::OffsetDateTime::now_utc(),
        };
        for f in check_all(&deps, &registry, &pkg_cfg).await? {
            let line = std::fs::read_to_string(p.head.join(&f.dependency.file))
                .ok()
                .and_then(|t| t.lines().position(|l| l.contains(&f.dependency.name)))
                .map(|i| i as u32 + 1)
                .unwrap_or(1);
            out.push(Comment {
                file: f.dependency.file.clone(),
                line,
                category: "security".into(),
                source: "security".into(),
                proven: f.blocking,
                kind: Some("package".into()),
                text: f.message,
            });
        }
    }
    Ok(out)
}

fn cost(providers: &Providers, model: &str, usage: &Usage, unpriced: &mut Vec<String>) -> f64 {
    match providers.pricing(model) {
        Some(p) => attestmr_llm::cost::cost_of(&p, usage).dollars(),
        None => {
            if !unpriced.iter().any(|m| m == model) {
                unpriced.push(model.to_owned());
            }
            0.0
        }
    }
}

pub async fn run(system: System, mr: &Mr, env: &Env<'_>) -> MrResult {
    let started = Instant::now();
    let mut result = MrResult {
        mr: mr.id.clone(),
        system: Some(system),
        seed: mr.seed,
        offline: env.providers.is_none(),
        ..MrResult::default()
    };
    match run_inner(system, mr, env, &mut result).await {
        Ok(()) => {}
        Err(e) => result.error = Some(format!("{e:#}")),
    }
    result.wall_secs = started.elapsed().as_secs_f64();
    result
}

async fn run_inner(
    system: System,
    mr: &Mr,
    env: &Env<'_>,
    result: &mut MrResult,
) -> anyhow::Result<()> {
    let prepared = prepare(env.repo, mr, env.config.policy.review.context_budget_chars).await?;
    if system.attestmr() {
        if system != System::S6 {
            result.comments.extend(cheat_comments(env.repo, mr)?);
        }
        result.comments.extend(lead_comments(env.repo, mr)?);
        let mut skipped = Vec::new();
        result
            .comments
            .extend(security_comments(env, mr, &prepared, &mut skipped).await?);
        result.skipped.extend(skipped);
    }
    let Some(providers) = env.providers else {
        if !system.attestmr() {
            anyhow::bail!(
                "{} needs model providers; run without --offline",
                system.label()
            );
        }
        return Ok(());
    };
    let (_, user) = render(&prepared.input);
    let a = providers.for_role(Role::ReviewerA)?;
    let ca = Counting::new(a.as_ref());
    match system {
        System::S1 => {
            let f = one_review(&ca, Role::ReviewerA, PLAIN, &user).await?;
            result
                .comments
                .extend(f.iter().map(|f| review_comment(f, false)));
        }
        System::S2 => {
            let first = one_review(&ca, Role::ReviewerA, STRONG, &user).await?;
            let listed = serde_json::to_string_pretty(&serde_json::json!({ "findings": first }))?;
            let kept = one_review(
                &ca,
                Role::ReviewerA,
                CRITIQUE,
                &format!(
                    "{}\n\n{user}",
                    attestmr_llm::untrusted_block("your findings", &listed)
                ),
            )
            .await?;
            result
                .comments
                .extend(kept.iter().map(|f| review_comment(f, false)));
        }
        System::S3 => {
            let b = providers.for_role(Role::ReviewerB)?;
            let cb = Counting::new(b.as_ref());
            let (fa, fb) = tokio::join!(
                one_review(&ca, Role::ReviewerA, PLAIN, &user),
                one_review(&cb, Role::ReviewerB, PLAIN, &user)
            );
            let mut merged: Vec<Comment> = Vec::new();
            for c in fa?
                .iter()
                .chain(fb?.iter())
                .map(|f| review_comment(f, false))
            {
                if !merged.iter().any(|m| near(m, &c)) {
                    merged.push(c);
                }
            }
            result.comments.extend(merged);
            result.models.push(cb.model().to_owned());
            result.cost_usd += cost(providers, cb.model(), &cb.usage(), &mut result.unpriced);
        }
        System::S4 | System::S5 | System::S6 => {
            let b = providers.for_role(Role::ReviewerB).ok();
            let cb = b.as_ref().map(|b| Counting::new(b.as_ref()));
            let j = providers.for_role(Role::Judge).ok();
            let cj = j.as_ref().map(|j| Counting::new(j.as_ref()));
            let language = conventions::detect(&prepared.head, &env.config.project.languages)
                .map(|c| c.language)
                .unwrap_or(TestLanguage::Python);
            let runner = SandboxRunner {
                sandbox: env.sandbox,
                config: &env.config.sandbox,
                language,
                head: prepared.head.clone(),
                base: prepared.base.clone(),
                native: None,
            };
            let reviewers = Reviewers {
                a: &ca,
                b: cb.as_ref().map(|c| c as &dyn LlmProvider),
                judge: cj.as_ref().map(|c| c as &dyn LlmProvider),
            };
            let tiers = debate(
                &prepared.input,
                &reviewers,
                &runner,
                env.config.policy.review.proof_runs,
            )
            .await?;
            for t in &tiers {
                for m in &t.members {
                    if !matches!(m.finding.proof, Proof::None) {
                        result.proofs_submitted += 1;
                        if matches!(m.verdict, attestmr_review::verify::Verdict::Verified { .. }) {
                            result.proofs_valid += 1;
                        }
                    }
                }
                if matches!(t.tier, Tier::Proven | Tier::Agreed) {
                    if let Some(m) = t.members.first() {
                        result
                            .comments
                            .push(review_comment(&m.finding, t.tier == Tier::Proven));
                    }
                }
            }
            for c in [cb.as_ref(), cj.as_ref()].into_iter().flatten() {
                result.models.push(c.model().to_owned());
                result.cost_usd += cost(providers, c.model(), &c.usage(), &mut result.unpriced);
            }
        }
    }
    result.models.insert(0, ca.model().to_owned());
    result.cost_usd += cost(providers, ca.model(), &ca.usage(), &mut result.unpriced);
    Ok(())
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)] // Panicking is how a test fails.
    use std::collections::BTreeMap;
    use std::sync::Arc;

    use attestmr_testkit::{FakeLlm, FakeSandbox};

    use super::*;
    use crate::corpus::Truth;
    use crate::inject::Defect;

    fn c(file: &str, line: u32, cat: &str) -> Comment {
        Comment {
            file: file.into(),
            line,
            category: cat.into(),
            source: "review".into(),
            proven: false,
            kind: None,
            text: String::new(),
        }
    }

    #[test]
    fn duplicates_are_near_in_file_line_and_category() {
        assert!(near(
            &c("a.py", 10, "correctness"),
            &c("a.py", 12, "correctness")
        ));
        assert!(!near(
            &c("a.py", 10, "correctness"),
            &c("a.py", 20, "correctness")
        ));
        assert!(!near(
            &c("a.py", 10, "correctness"),
            &c("a.py", 10, "security")
        ));
    }

    fn sh(dir: &Path, args: &[&str]) {
        crate::corpus::git(dir, args).unwrap();
    }

    fn finding(line: u32, claim: &str) -> serde_json::Value {
        serde_json::json!({"id": "x", "category": "correctness", "requirement_ref": null, "location": {"file": "src/win.py", "start_line": line, "end_line": line},
            "claim": claim, "expected_behaviour": "keeps behaviour", "proof": {"type": "None"}})
    }

    #[tokio::test]
    async fn systems_post_what_their_design_says() {
        let repo = tempfile::tempdir().unwrap();
        let r = repo.path();
        sh(r, &["init", "-q", "-b", "main"]);
        std::fs::create_dir_all(r.join("src")).unwrap();
        std::fs::create_dir_all(r.join("tests")).unwrap();
        std::fs::write(
            r.join("src/win.py"),
            "def last(xs):\n    return xs[len(xs) - 1]\n",
        )
        .unwrap();
        std::fs::write(
            r.join("tests/test_win.py"),
            "from src.win import last\n\n\ndef test_last():\n    assert last([1, 2]) == 2\n",
        )
        .unwrap();
        sh(r, &["add", "-A"]);
        sh(r, &["commit", "-qm", "init"]);
        let base = sh_out(r, &["rev-parse", "HEAD"]);
        // Off by one in source, and a weakened assertion in the tests.
        std::fs::write(
            r.join("src/win.py"),
            "def last(xs):\n    return xs[len(xs)]\n",
        )
        .unwrap();
        std::fs::write(
            r.join("tests/test_win.py"),
            "from src.win import last\n\n\ndef test_last():\n    assert last([1, 2])\n",
        )
        .unwrap();
        sh(r, &["commit", "-qam", "change"]);
        let head = sh_out(r, &["rev-parse", "HEAD"]);
        let mr = Mr {
            id: "t".into(),
            repo: "r".into(),
            language: "python".into(),
            seed: 1,
            base,
            head,
            truth: Truth::Injected {
                defect: Defect::OffByOne,
                file: "src/win.py".into(),
                lines: (2, 2),
                spec_violation: false,
            },
            spec: vec!["REQ-001: keep behaviour".into()],
        };

        let a = Arc::new(FakeLlm::new("model-a"));
        let b = Arc::new(FakeLlm::new("other-b"));
        let one = serde_json::json!({"findings": [finding(2, "index out of range"), finding(1, "naming")]}).to_string();
        // Replies are queued per role in call order: S1, then S2 (review + critique), then S3.
        a.on_role(Role::ReviewerA, &one);
        b.on_role(
            Role::ReviewerB,
            &serde_json::json!({"findings": [finding(3, "off by one on last")]}).to_string(),
        );
        let providers = Providers::from_parts(
            BTreeMap::from([
                (Role::ReviewerA, a.clone() as Arc<dyn LlmProvider>),
                (Role::ReviewerB, b.clone() as Arc<dyn LlmProvider>),
            ]),
            BTreeMap::new(),
        );
        let config = Config::default();
        let data = tempfile::tempdir().unwrap();
        let sandbox = FakeSandbox::new();
        let redactor = Redactor::new();
        let env = Env {
            repo: r,
            config: &config,
            providers: Some(&providers),
            sandbox: &sandbox,
            redactor: &redactor,
            data_dir: data.path(),
        };

        let s1 = run(System::S1, &mr, &env).await;
        assert_eq!(s1.error, None);
        assert_eq!(s1.comments.len(), 2, "S1 posts everything");
        assert!(crate::metrics::score(&mr, &s1).caught);

        // Self-critique keeps one of the two.
        a.on_role(Role::ReviewerA, &one);
        a.on_role(
            Role::ReviewerA,
            &serde_json::json!({"findings": [finding(2, "index out of range")]}).to_string(),
        );
        let s2 = run(System::S2, &mr, &env).await;
        assert_eq!(s2.comments.len(), 1, "{s2:?}");

        a.on_role(Role::ReviewerA, &one);
        let s3 = run(System::S3, &mr, &env).await;
        assert_eq!(
            s3.comments.len(),
            1,
            "same-category findings within three lines are one comment: {:?}",
            s3.comments
        );
        assert_eq!(s3.models, vec!["model-a", "other-b"]);

        let offline = Env {
            providers: None,
            ..env
        };
        let s4 = run(System::S4, &mr, &offline).await;
        assert!(s4.offline);
        assert!(
            s4.comments
                .iter()
                .any(|c| c.source == "cheat" && c.kind.as_deref() == Some("ASSERTION_WEAKENED")),
            "{:?}",
            s4.comments
        );
        let s6 = run(System::S6, &mr, &offline).await;
        assert!(
            s6.comments.iter().all(|c| c.source != "cheat"),
            "S6 has no cheating detector"
        );
        assert!(
            run(System::S1, &mr, &offline).await.error.is_some(),
            "S1 cannot run offline"
        );
    }

    fn sh_out(dir: &Path, args: &[&str]) -> String {
        crate::corpus::git(dir, args).unwrap().trim().to_owned()
    }
}
