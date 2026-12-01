//! Configuration, storage and services shared by the commands.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{bail, Context as _, Result};
use pg_core::{Config, Pipeline, Redactor, StepKind, StepRegistry, Store};
use pg_ingest::{IngestServices, IngestStep, SpecApprovalStep};
use pg_llm::Providers;
use pg_sandbox::{ContainerSandbox, Sandbox};

pub struct Context {
    pub config: Config,
    pub store: Store,
    pub data_dir: PathBuf,
    pub redactor: Redactor,
}

impl Context {
    /// A missing config file is fine for read-only commands; defaults apply.
    pub async fn load(config_path: &Path, data_dir: Option<&Path>) -> Result<Self> {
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
        })
    }

    /// Providers (API keys from the environment) and the sandbox, for commands that call models.
    pub async fn services(&self) -> Result<Arc<IngestServices>> {
        let providers = Providers::from_config(&self.config, &self.redactor)?;
        let sandbox: Option<Arc<dyn Sandbox>> = match &self.config.ingest.pdf_image {
            Some(_) => Some(Arc::new(
                ContainerSandbox::from_config(&self.config.sandbox, self.redactor.clone()).await?,
            )),
            None => None,
        };
        Ok(Arc::new(IngestServices {
            config: self.config.clone(),
            data_dir: self.data_dir.clone(),
            providers,
            sandbox,
        }))
    }

    /// The pipeline with every step this build can execute.
    pub fn pipeline(&self, services: &Arc<IngestServices>) -> Pipeline {
        let mut registry = StepRegistry::new();
        registry.register(StepKind::Ingest, Arc::new(IngestStep(services.clone())));
        registry.register(
            StepKind::SpecApproval,
            Arc::new(SpecApprovalStep {
                data_dir: self.data_dir.clone(),
            }),
        );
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
