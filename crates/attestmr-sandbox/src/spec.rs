use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::Duration;

use attestmr_core::config::{Language, SandboxConfig};

use crate::error::SandboxError;

/// Where the repository is mounted inside the container.
pub const WORKDIR: &str = "/work";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Network {
    /// No network interface besides loopback. The default for every step.
    Off,
    /// HTTPS to these hosts only, through the egress proxy. For dependency installation.
    Registries(Vec<String>),
    /// A private network shared with one service container and nothing
    /// else: no internet, no other containers. For black-box tests of an
    /// application that runs in its own image.
    Service(ServiceSpec),
}

/// A container started next to the main one, reachable from it as `alias`.
/// It mounts the same /work and has the same limits; it is stopped when the
/// main command ends.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServiceSpec {
    pub image: String,
    pub command: Vec<String>,
    pub env: BTreeMap<String, String>,
    /// Host name of the service on the private network.
    pub alias: String,
    /// Account to run as; the owner of /work when unset. A database image
    /// runs as its own account, which its tools require.
    pub user: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mount {
    pub host: PathBuf,
    pub container: String,
    pub read_only: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Limits {
    pub cpus: f64,
    pub memory_mb: u64,
    pub pids: u64,
    pub timeout: Duration,
    pub tmpfs_mb: u64,
}

impl Limits {
    pub fn from_config(c: &SandboxConfig) -> Self {
        Self {
            cpus: c.cpus,
            memory_mb: c.memory_mb,
            pids: c.pids_limit,
            timeout: Duration::from_secs(c.timeout_secs),
            tmpfs_mb: c.tmpfs_mb,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct SandboxSpec {
    pub image: String,
    /// Program and arguments, run without a shell unless the caller adds one.
    pub command: Vec<String>,
    /// Host directory mounted read-write at /work.
    pub workdir: PathBuf,
    pub env: BTreeMap<String, String>,
    pub network: Network,
    pub limits: Limits,
    /// Bytes kept from each of stdout and stderr.
    pub output_limit: usize,
    pub mounts: Vec<Mount>,
}

impl SandboxSpec {
    /// A network-off spec for `language` using the configured image and limits.
    pub fn for_language(
        config: &SandboxConfig,
        language: Language,
        workdir: impl Into<PathBuf>,
        command: Vec<String>,
    ) -> Result<Self, SandboxError> {
        let image = config.images.get(&language).cloned().ok_or_else(|| {
            SandboxError::InvalidSpec(format!("no image configured for {language:?}"))
        })?;
        Ok(Self {
            image,
            command,
            workdir: workdir.into(),
            env: BTreeMap::new(),
            network: Network::Off,
            limits: Limits::from_config(config),
            output_limit: config.output_limit_bytes,
            mounts: Vec::new(),
        })
    }

    /// Runs `script` with `sh -c`, for configured shell commands like test commands.
    pub fn shell(mut self, script: &str) -> Self {
        self.command = vec!["sh".into(), "-c".into(), script.into()];
        self
    }

    /// Allows HTTPS to the configured registries. Only for dependency installation.
    pub fn with_registry_access(mut self, config: &SandboxConfig) -> Self {
        self.network = Network::Registries(config.registries.clone());
        self
    }

    pub(crate) fn validate(&self) -> Result<(), SandboxError> {
        if self.command.is_empty() {
            return Err(SandboxError::InvalidSpec("empty command".into()));
        }
        if self.image.trim().is_empty() || self.image.starts_with('-') {
            return Err(SandboxError::InvalidSpec(format!(
                "bad image name {:?}",
                self.image
            )));
        }
        if !self.workdir.is_absolute() {
            return Err(SandboxError::InvalidSpec(
                "workdir must be an absolute path".into(),
            ));
        }
        for (k, v) in &self.env {
            let key_ok = !k.is_empty() && k.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
            if !key_ok || v.contains('\n') || v.contains('\0') {
                return Err(SandboxError::InvalidSpec(format!(
                    "environment variable {k:?} has an invalid name or value"
                )));
            }
        }
        // Commas would split the --mount option and inject extra mount fields.
        if self.workdir.to_string_lossy().contains(',') {
            return Err(SandboxError::InvalidSpec(
                "workdir path must not contain ','".into(),
            ));
        }
        for m in &self.mounts {
            let bad_chars = m.host.to_string_lossy().contains(',') || m.container.contains(',');
            if bad_chars
                || !m.host.is_absolute()
                || !m.container.starts_with('/')
                || m.container.contains(':')
            {
                return Err(SandboxError::InvalidSpec(format!("bad mount {m:?}")));
            }
        }
        if let Network::Service(svc) = &self.network {
            let alias_ok = !svc.alias.is_empty()
                && svc
                    .alias
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '-');
            if svc.command.is_empty()
                || svc.image.trim().is_empty()
                || svc.image.starts_with('-')
                || !alias_ok
            {
                return Err(SandboxError::InvalidSpec("bad service container".into()));
            }
        }
        if let Network::Registries(hosts) = &self.network {
            if hosts.is_empty() {
                return Err(SandboxError::InvalidSpec(
                    "registry access with an empty allow-list".into(),
                ));
            }
        }
        if self.limits.cpus <= 0.0 || self.limits.memory_mb == 0 || self.limits.timeout.is_zero() {
            return Err(SandboxError::InvalidSpec("limits must be positive".into()));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Output {
    /// `None` when the process was killed (timeout) and reported no code.
    pub exit_code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
    pub stdout_truncated: bool,
    pub stderr_truncated: bool,
    pub duration: Duration,
    pub timed_out: bool,
}

impl Output {
    pub fn success(&self) -> bool {
        self.exit_code == Some(0) && !self.timed_out
    }
}
