//! Pipeline steps for ingestion and spec approval, plus the human-facing
//! approval and answer flows shared by the CLI and forge comments.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use async_trait::async_trait;
use attestmr_core::config::Config;
use attestmr_core::{
    HumanDecision, Pipeline, Run, RunFiles, RunId, StepContext, StepError, StepHandler, StepKind,
    StepOutcome,
};
use attestmr_llm::{MeteredProvider, Providers};
use attestmr_sandbox::Sandbox;
use attestmr_spec::{approve, Command, FlagRecord, SourceDocument, Spec, SpecDir, SpecError};
use serde::{Deserialize, Serialize};

use crate::document::Document;
use crate::error::IngestError;
use crate::extract::{extract_requirements, ExtractOptions, LangOption};
use crate::{parse_document, ParseOptions};

/// What `attestmr ingest` recorded about the uploaded documents.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct InputManifest {
    pub lang: String,
    pub documents: Vec<InputFile>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct InputFile {
    pub name: String,
    pub sha256: String,
}

/// Copies documents into the run's input directory. Names are reduced to their
/// file name so a crafted path can't write outside the directory.
pub fn store_inputs(
    files: &RunFiles,
    paths: &[PathBuf],
    lang: LangOption,
) -> Result<InputManifest, IngestError> {
    let dir = files.inputs_dir();
    std::fs::create_dir_all(&dir)?;
    let mut documents: Vec<InputFile> = Vec::new();
    for path in paths {
        let base = path
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or_else(|| IngestError::Unsupported(path.display().to_string()))?;
        let mut name = base.to_owned();
        let mut n = 2;
        while documents.iter().any(|d| d.name == name) {
            name = format!("{n}-{base}");
            n += 1;
        }
        let bytes = std::fs::read(path)?;
        std::fs::write(dir.join(&name), &bytes)?;
        documents.push(InputFile {
            name,
            sha256: crate::sha256_hex(&bytes),
        });
    }
    let manifest = InputManifest {
        lang: match lang {
            LangOption::Auto => "auto",
            LangOption::En => "en",
            LangOption::Bn => "bn",
        }
        .to_owned(),
        documents,
    };
    std::fs::write(
        dir.join("manifest.json"),
        serde_json::to_vec_pretty(&manifest).unwrap_or_default(),
    )?;
    Ok(manifest)
}

fn read_manifest(files: &RunFiles) -> Result<InputManifest, IngestError> {
    let bytes = std::fs::read(files.inputs_dir().join("manifest.json"))?;
    serde_json::from_slice(&bytes)
        .map_err(|e| IngestError::Malformed(format!("input manifest: {e}")))
}

fn documents_path(files: &RunFiles) -> PathBuf {
    files.run_dir().join("documents.json")
}

pub fn read_documents(files: &RunFiles) -> Result<Vec<Document>, IngestError> {
    let bytes = std::fs::read(documents_path(files))?;
    serde_json::from_slice(&bytes)
        .map_err(|e| IngestError::Malformed(format!("documents.json: {e}")))
}

/// Shared by the steps; built once per process.
pub struct IngestServices {
    pub config: Config,
    pub data_dir: PathBuf,
    pub providers: Providers,
    pub sandbox: Option<Arc<dyn Sandbox>>,
}

fn failed(e: impl std::fmt::Display) -> StepError {
    StepError::Failed(e.to_string())
}

pub struct IngestStep(pub Arc<IngestServices>);

#[async_trait]
impl StepHandler for IngestStep {
    async fn run(&self, ctx: &StepContext) -> Result<StepOutcome, StepError> {
        let s = &self.0;
        let files = RunFiles::new(&s.data_dir, ctx.run.id);
        let manifest = read_manifest(&files).map_err(failed)?;
        let lang: LangOption = manifest.lang.parse().map_err(StepError::Failed)?;

        let opts = ParseOptions {
            sandbox: s.sandbox.as_deref(),
            sandbox_config: &s.config.sandbox,
            ingest: &s.config.ingest,
        };
        let mut documents = Vec::new();
        for input in &manifest.documents {
            let bytes = std::fs::read(files.inputs_dir().join(&input.name)).map_err(failed)?;
            if crate::sha256_hex(&bytes) != input.sha256 {
                return Err(StepError::Failed(format!(
                    "{} changed after upload",
                    input.name
                )));
            }
            documents.push(
                parse_document(&input.name, &bytes, &opts)
                    .await
                    .map_err(failed)?,
            );
        }
        std::fs::create_dir_all(files.run_dir()).map_err(failed)?;
        std::fs::write(
            documents_path(&files),
            serde_json::to_vec(&documents).unwrap_or_default(),
        )
        .map_err(failed)?;

        let triage = s.providers.for_role(attestmr_core::Role::Triage)?;
        let metered = MeteredProvider::new(
            triage.as_ref(),
            s.providers.pricing(triage.model()),
            ctx.ledger.clone(),
            StepKind::Ingest,
        );
        let cache = files.cache_dir();
        let extraction = extract_requirements(
            &documents,
            &ExtractOptions {
                provider: &metered,
                team_language: s.config.project.team_language,
                lang,
                cache_dir: Some(&cache),
            },
        )
        .await
        .map_err(failed)?;

        let repo = PathBuf::from(&ctx.run.repo);
        let interface =
            tokio::task::spawn_blocking(move || attestmr_analysis::public_interface(&repo))
                .await
                .map_err(failed)?;
        let (contract, contract_notes) = crate::contract::derive_contract(
            &metered,
            &extraction.requirements,
            &interface,
            &s.config.project.languages,
            Some(&cache),
        )
        .await
        .map_err(failed)?;

        let mut notes: Vec<String> = documents
            .iter()
            .flat_map(|d| d.notes.iter().map(move |n| format!("{}: {n}", d.name)))
            .collect();
        notes.extend(extraction.notes);
        notes.extend(contract_notes);
        let spec = Spec {
            schema_version: attestmr_spec::spec::SCHEMA_VERSION,
            run_id: ctx.run.id.to_string(),
            bilingual: extraction.bilingual,
            sources: documents
                .iter()
                .map(|d| SourceDocument {
                    name: d.name.clone(),
                    sha256: d.sha256.clone(),
                    language: serde_json::to_value(&d.lang)
                        .ok()
                        .and_then(|v| v.as_str().map(String::from))
                        .unwrap_or_else(|| "other".into()),
                })
                .collect(),
            requirements: extraction.requirements,
            contract,
            non_goals: extraction.non_goals,
            contradictions: extraction.contradictions,
            flags: documents
                .iter()
                .flat_map(|d| d.flags.iter())
                .map(|f| FlagRecord {
                    document: f.document.clone(),
                    block: f.block,
                    kind: serde_json::to_value(f.kind)
                        .ok()
                        .and_then(|v| v.as_str().map(String::from))
                        .unwrap_or_default(),
                    excerpt: f.excerpt.clone(),
                    reason: f.reason.clone(),
                })
                .collect(),
            quarantined: extraction.quarantined,
            notes,
        };
        let dir = SpecDir::new(&s.data_dir, &ctx.run.id.to_string());
        match dir.write(&spec) {
            // Re-running after approval (e.g. resume after a crash) must not touch the frozen spec.
            Err(SpecError::Frozen(_)) => {}
            other => other.map_err(failed)?,
        }
        Ok(StepOutcome::Completed(serde_json::json!({
            "spec": dir.markdown_path(),
            "requirements": spec.requirements.len(),
            "open_questions": spec.unanswered_questions(),
            "contradictions": spec.contradictions.len(),
            "flags": spec.flags.len(),
            "quarantined": spec.quarantined.len(),
            "contract_items": spec.contract.items.len(),
        })))
    }
}

pub struct SpecApprovalStep {
    pub data_dir: PathBuf,
}

#[async_trait]
impl StepHandler for SpecApprovalStep {
    async fn run(&self, ctx: &StepContext) -> Result<StepOutcome, StepError> {
        let dir = SpecDir::new(&self.data_dir, &ctx.run.id.to_string());
        // Already approved: a crash came between writing the approval and
        // completing the step. Finish without asking again.
        if let Some(a) = dir.approval().map_err(failed)? {
            return Ok(StepOutcome::Completed(
                serde_json::json!({ "spec_hash": a.spec_hash, "approved_by": a.approved_by }),
            ));
        }
        let spec = dir.read().map_err(failed)?;
        Ok(StepOutcome::WaitForHuman {
            reason: "the spec needs approval".to_owned(),
            detail: serde_json::json!({
                "spec": dir.markdown_path(),
                "open_questions": spec.unanswered_questions(),
                "contradictions": spec.contradictions.len(),
                "flags": spec.flags.len(),
            }),
        })
    }
}

/// Where the human request came from; decides who may act.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Origin {
    /// The local CLI: whoever can run it already has the data directory.
    Cli,
    /// A forge comment: the actor is the forge-authenticated author.
    Forge,
}

fn approvers_for(config: &Config, origin: Origin) -> Result<Vec<String>, IngestError> {
    let list = config.policy.spec_approvers.clone();
    // Without an explicit list, anyone able to comment could approve; refuse instead.
    if origin == Origin::Forge && list.is_empty() {
        return Err(IngestError::Extraction(
            "approval from merge request comments needs [policy] spec_approvers to be set".into(),
        ));
    }
    Ok(list)
}

/// Approves and freezes the spec, records its hash, and continues the run.
pub async fn approve_spec(
    pipeline: &Pipeline,
    config: &Config,
    data_dir: &Path,
    run: RunId,
    actor: &str,
    origin: Origin,
    accept_open_items: bool,
) -> Result<Run, IngestError> {
    let dir = SpecDir::new(data_dir, &run.to_string());
    let approvers = approvers_for(config, origin)?;
    let approval = match approve(&dir, actor, &approvers, accept_open_items) {
        Ok(a) => a,
        // A retry after a crash: the approval file exists, finish the bookkeeping.
        Err(SpecError::Frozen(_)) => dir
            .approval()
            .map_err(|e| IngestError::Extraction(e.to_string()))?
            .ok_or_else(|| IngestError::Extraction("approval vanished".into()))?,
        Err(e) => return Err(IngestError::Extraction(e.to_string())),
    };
    let current = pipeline
        .store()
        .load_run(run)
        .await
        .map_err(|e| IngestError::Extraction(e.to_string()))?;
    if current.spec_id.as_deref() != Some(approval.spec_hash.as_str()) {
        pipeline
            .store()
            .freeze_spec(run, &approval.spec_hash)
            .await
            .map_err(|e| IngestError::Extraction(e.to_string()))?;
    }
    let decision = HumanDecision {
        actor: actor.to_owned(),
        approved: true,
        note: accept_open_items.then(|| "approved with open items accepted".to_owned()),
        output: Some(serde_json::json!({ "spec_hash": approval.spec_hash, "approved_by": actor })),
    };
    match pipeline.decide(run, StepKind::SpecApproval, decision).await {
        Ok(r) => Ok(r),
        // Approval is recorded; the next step just isn't available in this build.
        Err(attestmr_core::CoreError::NoHandler(_)) => pipeline
            .store()
            .load_run(run)
            .await
            .map_err(|e| IngestError::Extraction(e.to_string())),
        Err(e) => Err(IngestError::Extraction(e.to_string())),
    }
}

/// Answers an open question, rewrites the spec files and records the answer.
#[allow(clippy::too_many_arguments)] // Each argument is a distinct input of the human action.
pub async fn answer(
    pipeline: &Pipeline,
    services: &IngestServices,
    run: RunId,
    requirement: &str,
    question: Option<&str>,
    text: &str,
    actor: &str,
    origin: Origin,
) -> Result<Spec, IngestError> {
    let err = |e: &dyn std::fmt::Display| IngestError::Extraction(e.to_string());
    let approvers = approvers_for(&services.config, origin)?;
    if !approvers.is_empty() && !approvers.iter().any(|a| a.eq_ignore_ascii_case(actor)) {
        return Err(IngestError::Extraction(format!(
            "{actor} is not allowed to answer spec questions"
        )));
    }
    let dir = SpecDir::new(&services.data_dir, &run.to_string());
    if let Some(a) = dir.approval().map_err(|e| err(&e))? {
        return Err(IngestError::Extraction(format!(
            "the spec is already approved ({})",
            &a.spec_hash[..12]
        )));
    }
    let mut spec = dir.read().map_err(|e| err(&e))?;
    let documents = read_documents(&RunFiles::new(&services.data_dir, run))?;
    let ledger = attestmr_core::CostLedger::load(
        pipeline.store().clone(),
        run,
        services.config.policy.budgets.clone(),
    )
    .await
    .map_err(|e| err(&e))?;
    let triage = services
        .providers
        .for_role(attestmr_core::Role::Triage)
        .map_err(|e| err(&e))?;
    let metered = MeteredProvider::new(
        triage.as_ref(),
        services.providers.pricing(triage.model()),
        ledger,
        StepKind::SpecApproval,
    );
    crate::answer::answer_question(
        &mut spec,
        &documents,
        requirement,
        question,
        text,
        actor,
        &metered,
    )
    .await?;
    dir.write(&spec).map_err(|e| err(&e))?;
    pipeline
        .store()
        .append_event(
            run,
            Some(StepKind::SpecApproval),
            "spec.answered",
            &serde_json::json!({ "requirement": requirement, "question": question, "by": actor, "spec_hash": spec.hash() }),
        )
        .await
        .map_err(|e| err(&e))?;
    Ok(spec)
}

/// Outcome of one comment command, for the reply posted back to the forge.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CommandOutcome {
    Approved {
        spec_hash: String,
    },
    Answered {
        requirement: String,
    },
    /// Commands handled by later pipeline stages.
    NotHandledHere,
}

pub async fn apply_command(
    pipeline: &Pipeline,
    services: &IngestServices,
    run: RunId,
    actor: &str,
    origin: Origin,
    command: &Command,
) -> Result<CommandOutcome, IngestError> {
    match command {
        Command::Approve { accept_open_items } => {
            let r = approve_spec(
                pipeline,
                &services.config,
                &services.data_dir,
                run,
                actor,
                origin,
                *accept_open_items,
            )
            .await?;
            Ok(CommandOutcome::Approved {
                spec_hash: r.spec_id.unwrap_or_default(),
            })
        }
        Command::Answer {
            requirement,
            question,
            text,
        } => {
            answer(
                pipeline,
                services,
                run,
                requirement,
                question.as_deref(),
                text,
                actor,
                origin,
            )
            .await?;
            Ok(CommandOutcome::Answered {
                requirement: requirement.clone(),
            })
        }
        _ => Ok(CommandOutcome::NotHandledHere),
    }
}
