//! Configuration, storage and services shared by the commands.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{bail, Context as _, Result};
use pg_core::{Config, Pipeline, Redactor, StepKind, StepRegistry, Store};
use pg_ingest::{IngestServices, IngestStep, SpecApprovalStep};
use pg_llm::Providers;
use pg_quality::cheat_step::CheatCheckStep;
use pg_quality::mutation_step::MutationStep;
use pg_quality::risk_step::RiskStep;
use pg_quality::step::TestStep;
use pg_review::step::{ReviewServices, ReviewStep};
use pg_sandbox::{ContainerSandbox, Sandbox, UnavailableSandbox};
use pg_security::step::{SecurityServices, SecurityStep};
use pg_spec::hidden::{HiddenServices, HiddenTestsStep};
use pg_workers::step::{CodeServices, CodeStep};

pub struct Context {
    pub config: Config,
    pub store: Store,
    pub data_dir: PathBuf,
    pub redactor: Redactor,
    pub allow_same_model: bool,
}

/// Everything the pipeline steps need, built once per command.
pub struct Services {
    /// Present when `[forge]` is configured and its credentials are available.
    pub open_mr: Option<Arc<pg_forge::step::OpenMrServices>>,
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
        let redactor = Redactor::new();
        let data_dir = match data_dir
            .map(Path::to_path_buf)
            .or_else(|| config.storage.data_dir.clone())
        {
            Some(d) => d,
            None => default_data_dir()?,
        };
        let store = match std::env::var("PROOFGATE_DATABASE_URL")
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
            store,
            data_dir,
            redactor,
            allow_same_model,
        })
    }

    /// Providers (API keys from the environment) and the sandbox, for commands that call models.
    pub async fn services(&self) -> Result<Services> {
        let providers = Providers::from_config(&self.config, &self.redactor)?;
        let sandbox: Arc<dyn Sandbox> = match ContainerSandbox::from_config(
            &self.config.sandbox,
            self.redactor.clone(),
        )
        .await
        {
            Ok(s) => Arc::new(s),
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
                let forge = pg_forge::from_config(cfg, &self.redactor)?;
                Some(Arc::new(pg_forge::step::OpenMrServices {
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
        registry.register(StepKind::Code, Arc::new(CodeStep(services.code.clone())));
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
        registry.register(StepKind::Learn, Arc::new(pg_learn::capture::LearnStep));
        match &services.open_mr {
            Some(open_mr) => registry.register(
                StepKind::OpenMr,
                Arc::new(pg_forge::step::OpenMrStep(open_mr.clone())),
            ),
            None => registry.register(StepKind::OpenMr, Arc::new(pg_forge::step::NoForgeStep)),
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
        return Ok(PathBuf::from(xdg).join("proofgate"));
    }
    if let Some(appdata) = std::env::var_os("APPDATA").filter(|v| !v.is_empty()) {
        return Ok(PathBuf::from(appdata).join("proofgate"));
    }
    match std::env::var_os("HOME").filter(|v| !v.is_empty()) {
        Some(home) => Ok(PathBuf::from(home).join(".local/share/proofgate")),
        None => bail!("cannot find a data directory; set PROOFGATE_DATA_DIR"),
    }
}
