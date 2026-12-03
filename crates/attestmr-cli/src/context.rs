//! Configuration, storage and services shared by the commands.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{bail, Context as _, Result};
use attestmr_core::{Config, Pipeline, Redactor, StepKind, StepRegistry, Store};
use attestmr_ingest::{IngestServices, IngestStep, SpecApprovalStep};
use attestmr_llm::Providers;
use attestmr_quality::cheat_step::CheatCheckStep;
use attestmr_quality::mutation_step::MutationStep;
use attestmr_quality::risk_step::RiskStep;
use attestmr_quality::step::TestStep;
use attestmr_review::step::{ReviewServices, ReviewStep};
use attestmr_sandbox::{ContainerSandbox, Sandbox, UnavailableSandbox};
use attestmr_security::step::{SecurityServices, SecurityStep};
use attestmr_spec::hidden::{HiddenServices, HiddenTestsStep};
use attestmr_workers::step::{CodeServices, CodeStep};

pub struct Context {
    pub config: Config,
    /// Where the configuration was read from, to find it in a run's base.
    pub config_path: PathBuf,
    pub store: Store,
    pub data_dir: PathBuf,
    pub redactor: Redactor,
    pub allow_same_model: bool,
}

/// Everything the pipeline steps need, built once per command.
pub struct Services {
    /// Present when `[forge]` is configured and its credentials are available.
    pub open_mr: Option<Arc<attestmr_forge::step::OpenMrServices>>,
    pub ingest: Arc<IngestServices>,
    pub hidden: Arc<HiddenServices>,
    pub code: Arc<CodeServices>,
    pub security: Arc<SecurityServices>,
}

impl Context {
    /// A missing config file is fine for read-only commands; defaults apply.
    pub async fn load(
        config_path: &Path,
        data_dir: Option<&Path>,
        allow_same_model: bool,
    ) -> Result<Self> {
        let config = if config_path.exists() {
            Config::load(config_path)?
        } else {
            Config::default()
        };
        // Before any client is built, so every connection is checked.
        attestmr_core::privacy::install(&config);
        let redactor = Redactor::new();
        let data_dir = match data_dir
            .map(Path::to_path_buf)
            .or_else(|| config.storage.data_dir.clone())
        {
            Some(d) => d,
            None => default_data_dir()?,
        };
        let store = match std::env::var("ATTESTMR_DATABASE_URL")
            .ok()
            .or_else(|| config.storage.database_url.clone())
        {
            Some(url) => Store::connect(&url, redactor.clone()).await?,
            None => Store::open_in(&data_dir, redactor.clone())
                .await
                .with_context(|| format!("opening data directory {}", data_dir.display()))?,
        };
        Ok(Self {
            config,
            config_path: config_path.to_path_buf(),
            store,
            data_dir,
            redactor,
            allow_same_model,
        })
    }

    /// The context a run executes with. The configuration and the Compose
    /// file come from the run's base branch: a merge request that edits
    /// them (to switch a check off, or to run another image) gets them
    /// applied only after it is merged. Locally, ATTESTMR_CONFIG_FROM_WORKTREE=1
    /// tries out an edited configuration; CI ignores it.
    pub fn for_run(
        &self,
        repo: &Path,
        base: &str,
        out: &mut impl std::io::Write,
    ) -> Result<Context> {
        let mut config = self.config.clone();
        let worktree_ok = std::env::var("ATTESTMR_CONFIG_FROM_WORKTREE").as_deref() == Ok("1")
            && std::env::var_os("CI").is_none();
        let repo_abs = repo.canonicalize().unwrap_or_else(|_| repo.to_path_buf());
        let rel = self
            .config_path
            .canonicalize()
            .ok()
            .and_then(|p| p.strip_prefix(&repo_abs).ok().map(Path::to_path_buf));
        if let (Some(rel), false) = (rel, worktree_ok) {
            let rel = rel.to_string_lossy().replace('\\', "/");
            if let Some(text) = attestmr_analysis::diff::file_at(repo, base, &rel) {
                let current = std::fs::read_to_string(&self.config_path).unwrap_or_default();
                if text != current {
                    config =
                        Config::from_toml(&text).with_context(|| format!("{rel} on {base}"))?;
                    writeln!(
                        out,
                        "{rel} differs from {base}; using {base}'s version (changes apply once merged)"
                    )?;
                }
            }
        }
        let compose = config
            .project
            .compose_file
            .as_deref()
            .and_then(|f| attestmr_analysis::diff::file_at(repo, base, f));
        let pinned = attestmr_sandbox::services::resolve(&config.project, compose.as_deref())
            .map_err(anyhow::Error::msg)?;
        config.project.services = pinned
            .into_iter()
            .map(|s| attestmr_core::config::ServiceConfig {
                name: s.alias,
                image: s.image,
                env: s.env,
                command: s.command,
                ready: s.ready,
            })
            .collect();
        config.project.compose_file = None;
        Ok(Context {
            config,
            config_path: self.config_path.clone(),
            store: self.store.clone(),
            data_dir: self.data_dir.clone(),
            redactor: self.redactor.clone(),
            allow_same_model: self.allow_same_model,
        })
    }

    /// Providers (API keys from the environment) and the sandbox, for commands that call models.
    /// The sandbox alone, for commands that call no model: they must work
    /// without provider API keys.
    pub async fn sandbox(&self) -> Arc<dyn Sandbox> {
        match ContainerSandbox::from_config(&self.config.sandbox, self.redactor.clone()).await {
            Ok(s) => Arc::new(self.with_cache(s)),
            Err(e) => Arc::new(UnavailableSandbox {
                reason: e.to_string(),
            }),
        }
    }

    fn with_cache(&self, s: ContainerSandbox) -> ContainerSandbox {
        if self.config.sandbox.dependency_cache {
            s.with_dependency_cache(self.data_dir.join("cache").join("deps"))
        } else {
            s
        }
    }

    pub async fn services(&self) -> Result<Services> {
        let providers = Providers::from_config(&self.config, &self.redactor)?;
        let sandbox: Arc<dyn Sandbox> = match ContainerSandbox::from_config(
            &self.config.sandbox,
            self.redactor.clone(),
        )
        .await
        {
            Ok(s) => Arc::new(self.with_cache(s)),
            Err(e) => Arc::new(UnavailableSandbox {
                reason: e.to_string(),
            }),
        };
        let ingest = Arc::new(IngestServices {
            config: self.config.clone(),
            data_dir: self.data_dir.clone(),
            providers: providers.clone(),
            // PDFs fall back to the built-in extractor without a pdftotext image.
            sandbox: self
                .config
                .ingest
                .pdf_image
                .is_some()
                .then(|| sandbox.clone()),
        });
        let code = Arc::new(CodeServices {
            config: self.config.clone(),
            data_dir: self.data_dir.clone(),
            sandbox: sandbox.clone(),
            redactor: self.redactor.clone(),
        });
        let security = Arc::new(SecurityServices {
            config: self.config.clone(),
            data_dir: self.data_dir.clone(),
            sandbox: sandbox.clone(),
            redactor: self.redactor.clone(),
            providers: providers.clone(),
        });
        let open_mr = match &self.config.forge {
            Some(cfg) => {
                let forge = attestmr_forge::from_config(cfg, &self.redactor)?;
                Some(Arc::new(attestmr_forge::step::OpenMrServices {
                    config: self.config.clone(),
                    data_dir: self.data_dir.clone(),
                    forge,
                    providers: providers.clone(),
                    redactor: self.redactor.clone(),
                }))
            }
            None => None,
        };
        let hidden = Arc::new(HiddenServices {
            config: self.config.clone(),
            data_dir: self.data_dir.clone(),
            providers,
            sandbox,
            redactor: self.redactor.clone(),
            allow_same_model: self.allow_same_model,
        });
        Ok(Services {
            open_mr,
            security,
            ingest,
            hidden,
            code,
        })
    }

    /// The pipeline with every step this build can execute.
    pub fn pipeline(&self, services: &Services) -> Pipeline {
        self.pipeline_with(services, None)
    }

    /// The pipeline, with `code` standing in for the coding agent: review
    /// mode checks a branch someone else wrote.
    pub fn pipeline_with(
        &self,
        services: &Services,
        code: Option<Arc<dyn attestmr_core::pipeline::StepHandler>>,
    ) -> Pipeline {
        let mut registry = StepRegistry::new();
        registry.register(
            StepKind::Ingest,
            Arc::new(IngestStep(services.ingest.clone())),
        );
        registry.register(
            StepKind::SpecApproval,
            Arc::new(SpecApprovalStep {
                data_dir: self.data_dir.clone(),
            }),
        );
        registry.register(
            StepKind::HiddenTests,
            Arc::new(HiddenTestsStep(services.hidden.clone())),
        );
        registry.register(
            StepKind::Code,
            code.unwrap_or_else(|| Arc::new(CodeStep(services.code.clone()))),
        );
        registry.register(StepKind::Test, Arc::new(TestStep(services.code.clone())));
        registry.register(
            StepKind::CheatCheck,
            Arc::new(CheatCheckStep(services.code.clone())),
        );
        registry.register(
            StepKind::Mutation,
            Arc::new(MutationStep(services.code.clone())),
        );
        registry.register(StepKind::Risk, Arc::new(RiskStep(services.code.clone())));
        registry.register(
            StepKind::Security,
            Arc::new(SecurityStep(services.security.clone())),
        );
        registry.register(
            StepKind::Review,
            Arc::new(ReviewStep(Arc::new(ReviewServices {
                code: services.code.clone(),
                security: services.security.clone(),
            }))),
        );
        registry.register(
            StepKind::Learn,
            Arc::new(attestmr_learn::capture::LearnStep),
        );
        match &services.open_mr {
            Some(open_mr) => registry.register(
                StepKind::OpenMr,
                Arc::new(attestmr_forge::step::OpenMrStep(open_mr.clone())),
            ),
            None => registry.register(
                StepKind::OpenMr,
                Arc::new(attestmr_forge::step::NoForgeStep),
            ),
        };
        Pipeline::new(
            self.store.clone(),
            registry,
            self.config.policy.budgets.clone(),
        )
    }
}

fn default_data_dir() -> Result<PathBuf> {
    if let Some(xdg) = std::env::var_os("XDG_DATA_HOME").filter(|v| !v.is_empty()) {
        return Ok(PathBuf::from(xdg).join("attestmr"));
    }
    if let Some(appdata) = std::env::var_os("APPDATA").filter(|v| !v.is_empty()) {
        return Ok(PathBuf::from(appdata).join("attestmr"));
    }
    match std::env::var_os("HOME").filter(|v| !v.is_empty()) {
        Some(home) => Ok(PathBuf::from(home).join(".local/share/attestmr")),
        None => bail!("cannot find a data directory; set ATTESTMR_DATA_DIR"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn git(dir: &Path, args: &[&str]) {
        let ok = std::process::Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
            .args(args)
            .status()
            .is_ok_and(|s| s.success());
        assert!(ok, "git {args:?}");
    }

    #[tokio::test]
    async fn a_run_uses_the_base_branch_configuration_and_services() {
        let repo = tempfile::tempdir().unwrap();
        let r = repo.path();
        let base_cfg =
            "[project]\ntest_commands = [\"pytest\"]\ncompose_file = \"docker-compose.yml\"\n";
        std::fs::write(r.join("attestmr.toml"), base_cfg).unwrap();
        std::fs::write(
            r.join("docker-compose.yml"),
            "services:\n  db:\n    image: postgres:16\n",
        )
        .unwrap();
        git(r, &["init", "-q", "-b", "main"]);
        git(r, &["add", "-A"]);
        git(r, &["commit", "-qm", "base"]);
        git(r, &["checkout", "-qb", "change"]);
        // The change tries to drop its tests and swap the database image.
        std::fs::write(
            r.join("attestmr.toml"),
            "[project]\ntest_commands = []\ncompose_file = \"docker-compose.yml\"\n",
        )
        .unwrap();
        std::fs::write(
            r.join("docker-compose.yml"),
            "services:\n  db:\n    image: attacker/anything\n",
        )
        .unwrap();
        git(r, &["commit", "-qam", "change"]);

        let data = tempfile::tempdir().unwrap();
        let ctx = Context::load(&r.join("attestmr.toml"), Some(data.path()), false)
            .await
            .unwrap();
        assert!(
            ctx.config.project.test_commands.is_empty(),
            "the checkout has the edited file"
        );
        let mut out = Vec::new();
        let run_ctx = ctx.for_run(r, "main", &mut out).unwrap();
        assert_eq!(run_ctx.config.project.test_commands, ["pytest"]);
        assert_eq!(run_ctx.config.project.services[0].image, "postgres:16");
        assert!(String::from_utf8_lossy(&out).contains("using main's version"));
    }
}
