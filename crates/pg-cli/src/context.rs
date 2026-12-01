//! Configuration and storage shared by the commands.

use std::path::{Path, PathBuf};

use anyhow::{bail, Context as _, Result};
use pg_core::{Config, Redactor, Store};

pub struct Context {
    pub config: Config,
    pub store: Store,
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
        let store = match std::env::var("PROOFGATE_DATABASE_URL")
            .ok()
            .or_else(|| config.storage.database_url.clone())
        {
            Some(url) => Store::connect(&url, redactor).await?,
            None => {
                let dir = match data_dir
                    .map(Path::to_path_buf)
                    .or_else(|| config.storage.data_dir.clone())
                {
                    Some(d) => d,
                    None => default_data_dir()?,
                };
                Store::open_in(&dir, redactor)
                    .await
                    .with_context(|| format!("opening data directory {}", dir.display()))?
            }
        };
        Ok(Self { config, store })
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
