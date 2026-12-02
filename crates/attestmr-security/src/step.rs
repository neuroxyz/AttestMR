//! The `security` pipeline step.

use std::path::PathBuf;
use std::sync::Arc;

use async_trait::async_trait;
use attestmr_core::config::Config;
use attestmr_core::{Redactor, Role, StepContext, StepError, StepHandler, StepKind, StepOutcome};
use attestmr_llm::{MeteredProvider, Providers};
use attestmr_sandbox::Sandbox;
use time::OffsetDateTime;

use crate::gate::{apply_dismissals, decide, HumanDismissal, DISMISS_EVENT};
use crate::manifests;
use crate::packages::{check_all, PackageCheckConfig};
use crate::registry::{Registry, RegistryUrls};
use crate::scanners::{checkouts, run, ScanInput};

pub struct SecurityServices {
    pub config: Config,
    pub data_dir: PathBuf,
    pub sandbox: Arc<dyn Sandbox>,
    pub redactor: Redactor,
    pub providers: Providers,
}

pub struct SecurityStep(pub Arc<SecurityServices>);

fn failed(e: impl std::fmt::Display) -> StepError {
    StepError::Failed(e.to_string())
}

fn git_show(repo: &std::path::Path, rev: &str, path: &str) -> Option<String> {
    let out = std::process::Command::new("git")
        .arg("-C")
        .arg(repo)
        .args([
            "-c",
            "core.hooksPath=/dev/null",
            "show",
            &format!("{rev}:{path}"),
        ])
        .output()
        .ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}

#[async_trait]
impl StepHandler for SecurityStep {
    async fn run(&self, ctx: &StepContext) -> Result<StepOutcome, StepError> {
        let s = &self.0;
        let cfg = &s.config.security;
        let repo = PathBuf::from(&ctx.run.repo);
        let branch = ctx
            .run
            .step(StepKind::Code)
            .and_then(|st| st.output.as_ref())
            .and_then(|o| o["branch"].as_str())
            .map(String::from)
            .ok_or_else(|| failed("the code step recorded no work branch"))?;

        let tmp = tempfile::tempdir().map_err(failed)?;
        let (base_dir, head_dir, merge_base) =
            checkouts(&repo, &ctx.run.base_ref, &branch, tmp.path())
                .await
                .map_err(failed)?;
        let changed_out = std::process::Command::new("git")
            .arg("-C")
            .arg(&repo)
            .args([
                "-c",
                "core.hooksPath=/dev/null",
                "diff",
                "--name-only",
                "--diff-filter=d",
                "-z",
                &format!("{}...{branch}", ctx.run.base_ref),
            ])
            .output()
            .map_err(failed)?;
        let changed: Vec<String> = String::from_utf8_lossy(&changed_out.stdout)
            .split('\0')
            .filter(|p| !p.is_empty())
            .map(String::from)
            .collect();

        // Files whose content (and base) is unchanged since an earlier scan with
        // the same configuration reuse that scan's findings; only the rest are
        // scanned again. Gitleaks works on commits and always runs.
        let cache_dir = s.data_dir.join("cache").join("scan");
        let cfg_hash = {
            use sha2::Digest;
            hex::encode(sha2::Sha256::digest(
                serde_json::to_vec(cfg).unwrap_or_default(),
            ))
        };
        let key_for = |path: &str| {
            use sha2::Digest;
            let mut h = sha2::Sha256::new();
            h.update(cfg_hash.as_bytes());
            h.update(path.as_bytes());
            h.update(std::fs::read(head_dir.join(path)).unwrap_or_default());
            h.update([0u8]);
            h.update(std::fs::read(base_dir.join(path)).unwrap_or_default());
            hex::encode(h.finalize())
        };
        let mut cached: Vec<crate::finding::Finding> = Vec::new();
        let mut todo: Vec<String> = Vec::new();
        for path in &changed {
            match std::fs::read(cache_dir.join(format!("{}.json", key_for(path))))
                .ok()
                .and_then(|b| serde_json::from_slice::<Vec<crate::finding::Finding>>(&b).ok())
            {
                Some(found) => cached.extend(found),
                None => todo.push(path.clone()),
            }
        }
        let reused = changed.len() - todo.len();
        let scan = run(
            cfg,
            s.sandbox.as_ref(),
            &s.config.sandbox,
            &s.redactor,
            &ScanInput {
                head: &head_dir,
                base: &base_dir,
                merge_base: &merge_base,
                changed: &todo,
            },
        )
        .await
        .map_err(failed)?;
        // Only a run where every file scanner worked is worth remembering.
        if scan.tools.iter().all(|t| t.ok) {
            let _ = std::fs::create_dir_all(&cache_dir);
            for path in &todo {
                let mine: Vec<&crate::finding::Finding> = scan
                    .findings
                    .iter()
                    .filter(|f| &f.file == path && f.tool != "gitleaks")
                    .collect();
                let _ = std::fs::write(
                    cache_dir.join(format!("{}.json", key_for(path))),
                    serde_json::to_vec(&mine).unwrap_or_default(),
                );
            }
        }
        let mut findings = scan.findings;
        findings.extend(cached);

        // Dependencies added or changed in any manifest.
        let mut deps = Vec::new();
        for path in changed.iter().filter(|p| manifests::is_manifest(p)) {
            if let Some(head) = git_show(&repo, &branch, path) {
                deps.extend(manifests::changed(
                    git_show(&repo, &merge_base, path).as_deref(),
                    &head,
                    path,
                ));
            }
        }
        let registry = Registry::new(
            RegistryUrls::from_config(&cfg.registry_urls),
            Some(s.data_dir.join("cache").join("registry")),
        )
        .map_err(failed)?;
        let pkg_cfg = PackageCheckConfig {
            min_age_days: cfg.min_package_age_days,
            license_allow: &cfg.license_allow,
            data_dir: Some(&s.data_dir),
            now: OffsetDateTime::now_utc(),
        };
        let packages = check_all(&deps, &registry, &pkg_cfg)
            .await
            .map_err(failed)?;

        let humans: Vec<HumanDismissal> = ctx
            .store
            .events_of_kind(ctx.run.id, DISMISS_EVENT)
            .await?
            .into_iter()
            .filter_map(|e| serde_json::from_value(e.payload).ok())
            .collect();
        apply_dismissals(&mut findings, &cfg.dismiss, &humans);

        let mut notes = Vec::new();
        match s.providers.for_role(Role::Triage) {
            Ok(p) => {
                let metered = MeteredProvider::new(
                    p.as_ref(),
                    s.providers.pricing(p.model()),
                    ctx.ledger.clone(),
                    StepKind::Security,
                );
                if let Err(e) = crate::triage::triage(&mut findings, &head_dir, &metered).await {
                    if let attestmr_llm::LlmError::Budget(b) = e {
                        return Err(StepError::Budget(b));
                    }
                    notes.push(format!("triage unavailable: {e}"));
                }
            }
            Err(_) => {
                notes.push("no triage provider configured; findings are not explained".into())
            }
        }

        let gate = decide(cfg, &findings, &packages);
        let sarif = crate::sarif::export(&findings);
        let run_dir = s.data_dir.join("runs").join(ctx.run.id.to_string());
        std::fs::create_dir_all(&run_dir).map_err(failed)?;
        std::fs::write(
            run_dir.join("security.sarif"),
            serde_json::to_vec_pretty(&sarif).unwrap_or_default(),
        )
        .map_err(failed)?;

        let payload = serde_json::json!({
            "findings": findings,
            "packages": packages,
            "tools": scan.tools,
            "gate": gate,
            "blocking": gate.blocks(),
            "notes": notes,
            "reused_scans": reused,
        });
        ctx.store
            .append_event(
                ctx.run.id,
                Some(StepKind::Security),
                "security.findings",
                &payload,
            )
            .await?;
        Ok(StepOutcome::Completed(payload))
    }
}

/// Records a human dismissal from `/attestmr dismiss <id> <reason>`.
pub async fn record_dismissal(
    store: &attestmr_core::Store,
    run: attestmr_core::RunId,
    finding: &str,
    by: &str,
    reason: &str,
) -> Result<(), attestmr_core::CoreError> {
    let d = HumanDismissal {
        finding: finding.to_owned(),
        by: by.to_owned(),
        reason: reason.to_owned(),
    };
    store
        .append_event(
            run,
            Some(StepKind::Security),
            DISMISS_EVENT,
            &serde_json::to_value(d).unwrap_or_default(),
        )
        .await
        .map(|_| ())
}
