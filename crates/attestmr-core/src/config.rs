//! Typed `attestmr.toml`.
//!
//! Every section rejects unknown keys so a typo fails loudly instead of silently
//! falling back to a default, which matters for security-relevant settings such
//! as network allow-lists and budgets.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::error::CoreError;
use crate::money::Usd;
use crate::run::StepKind;

/// File name looked up at the repository root.
pub const CONFIG_FILE: &str = "attestmr.toml";

/// The commented starter file written by `attestmr init`.
pub const CONFIG_TEMPLATE: &str = include_str!("config_template.toml");

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Config {
    #[serde(default)]
    pub project: ProjectConfig,
    /// Named LLM providers. The key is a free-form name used in reports.
    #[serde(default)]
    pub providers: BTreeMap<String, ProviderConfig>,
    /// Prices per model id, used for cost tracking and budgets.
    #[serde(default)]
    pub pricing: BTreeMap<String, ModelPricing>,
    #[serde(default)]
    pub sandbox: SandboxConfig,
    #[serde(default)]
    pub ingest: IngestConfig,
    #[serde(default)]
    pub workers: WorkersConfig,
    #[serde(default)]
    pub security: SecurityConfig,
    #[serde(default)]
    pub memory: MemoryConfig,
    #[serde(default)]
    pub forge: Option<ForgeConfig>,
    #[serde(default)]
    pub policy: PolicyConfig,
    #[serde(default)]
    pub paths: PathsConfig,
    #[serde(default)]
    pub privacy: PrivacyConfig,
    #[serde(default)]
    pub storage: StorageConfig,
}

#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum Language {
    Python,
    Typescript,
    Javascript,
    Rust,
    Go,
    Java,
    Kotlin,
    Php,
    Csharp,
    Swift,
    Dart,
    Ruby,
    /// C and C++.
    Cpp,
}

/// Language used for human-facing text such as specs and summaries.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum TeamLanguage {
    #[default]
    En,
    Bn,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ProjectConfig {
    #[serde(default)]
    pub languages: Vec<Language>,
    /// Shell commands run inside the sandbox, from the repository root.
    #[serde(default)]
    pub test_commands: Vec<String>,
    #[serde(default)]
    pub build_commands: Vec<String>,
    #[serde(default)]
    pub lint_commands: Vec<String>,
    /// Dependency installation, run with network access to `[sandbox] registries` only.
    #[serde(default)]
    pub install_commands: Vec<String>,
    /// How to invoke the project's CLI, for contracts with CLI commands (e.g. "python -m orders.cli").
    #[serde(default)]
    pub cli_command: Option<String>,
    /// Starts the service for contracts with HTTP endpoints; must listen on `serve_port`.
    #[serde(default)]
    pub serve_command: Option<String>,
    #[serde(default = "default_serve_port")]
    pub serve_port: u16,
    /// Runs the tests with coverage. Defaults per language: coverage.py, c8, cargo-llvm-cov.
    #[serde(default)]
    pub coverage_command: Option<String>,
    /// Report written by `coverage_command`, relative to the repository root.
    #[serde(default)]
    pub coverage_report: Option<String>,
    #[serde(default)]
    pub coverage_format: Option<CoverageFormat>,
    #[serde(default)]
    pub team_language: TeamLanguage,
    /// Databases, caches and brokers the tests, the service and proofs
    /// need. Each runs from its own image on a private network, reachable
    /// by `name`. Read from the base branch, so a merge request cannot
    /// change what runs during its own check.
    #[serde(default)]
    pub services: Vec<ServiceConfig>,
    /// Also take services from this Compose file (entries with an `image`;
    /// the ones built from the repository are the application itself).
    #[serde(default)]
    pub compose_file: Option<String>,
    /// Environment for test, serve and proof commands, e.g. pointing the
    /// application at a service: `SPRING_DATASOURCE_URL =
    /// "jdbc:postgresql://db:5432/app"`.
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    /// Images that tests may start themselves (Testcontainers), e.g.
    /// `["postgres:16", "confluentinc/cp-kafka"]`. When set, test commands
    /// get a filtered Docker API; empty means tests cannot start containers.
    #[serde(default)]
    pub container_images: Vec<String>,
    /// Run the tests, the services and the other components in one network
    /// namespace, as on a developer machine: `localhost:5432` reaches the
    /// database and `localhost:8761` the discovery server. Use it when the
    /// project's configuration points at `localhost`; every service must
    /// listen on its own port.
    #[serde(default)]
    pub shared_localhost: bool,
    /// Parts of a monorepo, each with its own folder, toolchain and
    /// commands. A run checks the components its change touches; the
    /// top-level commands apply when there are none.
    #[serde(default)]
    pub components: Vec<ComponentConfig>,
    /// The component black-box hidden tests call (e.g. the API gateway).
    /// Every other component with a `serve_command` runs next to it, reachable
    /// by its component name. Default: the first component that serves.
    #[serde(default)]
    pub entry_component: Option<String>,
    /// Set by `service_view`: the other serving components, by name.
    #[serde(skip)]
    pub companions: Vec<(String, ProjectConfig)>,
}

/// One part of a monorepo: a service, a library or a frontend.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ComponentConfig {
    pub name: String,
    /// Folder relative to the repository root; commands run from here.
    pub path: String,
    #[serde(default)]
    pub languages: Vec<Language>,
    #[serde(default)]
    pub install_commands: Vec<String>,
    #[serde(default)]
    pub build_commands: Vec<String>,
    #[serde(default)]
    pub test_commands: Vec<String>,
    #[serde(default)]
    pub lint_commands: Vec<String>,
    #[serde(default)]
    pub serve_command: Option<String>,
    #[serde(default)]
    pub serve_port: Option<u16>,
    #[serde(default)]
    pub cli_command: Option<String>,
    #[serde(default)]
    pub coverage_command: Option<String>,
    /// Relative to the component's folder.
    #[serde(default)]
    pub coverage_report: Option<String>,
    #[serde(default)]
    pub coverage_format: Option<CoverageFormat>,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    /// Whether this component starts next to the entry component for
    /// black-box hidden tests (default: yes when it has a `serve_command`).
    /// `false` leaves out a service the tests do not need, such as one that
    /// only starts with a real API key.
    #[serde(default)]
    pub companion: Option<bool>,
}

impl ComponentConfig {
    /// Whether a repository-relative path lies in this component's folder.
    pub fn contains(&self, file: &str) -> bool {
        let p = self.path.trim_matches('/');
        p.is_empty() || p == "." || file == p || file.starts_with(&format!("{p}/"))
    }
}

impl ProjectConfig {
    /// The component as a project of its own: its commands run from its
    /// folder, with the project's services and environment.
    pub fn component_view(&self, c: &ComponentConfig) -> ProjectConfig {
        let dir = c.path.trim_matches('/');
        let at = |cmd: &String| -> String {
            if dir.is_empty() || dir == "." {
                cmd.clone()
            } else {
                format!("cd '{}' && {cmd}", dir.replace('\'', "'\\''"))
            }
        };
        let mut env = self.env.clone();
        env.extend(c.env.clone());
        ProjectConfig {
            languages: if c.languages.is_empty() {
                self.languages.clone()
            } else {
                c.languages.clone()
            },
            install_commands: c.install_commands.iter().map(at).collect(),
            build_commands: c.build_commands.iter().map(at).collect(),
            test_commands: c.test_commands.iter().map(at).collect(),
            lint_commands: c.lint_commands.iter().map(at).collect(),
            serve_command: c.serve_command.as_ref().map(at),
            serve_port: c.serve_port.unwrap_or(self.serve_port),
            cli_command: c.cli_command.as_ref().map(at),
            coverage_command: c.coverage_command.as_ref().map(at),
            coverage_report: c.coverage_report.as_ref().map(|r| {
                if dir.is_empty() || dir == "." {
                    r.clone()
                } else {
                    format!("{dir}/{r}")
                }
            }),
            coverage_format: c.coverage_format,
            team_language: self.team_language,
            services: self.services.clone(),
            compose_file: self.compose_file.clone(),
            env,
            container_images: self.container_images.clone(),
            components: Vec::new(),
            entry_component: None,
            companions: Vec::new(),
            shared_localhost: self.shared_localhost,
        }
    }

    /// The projects a change to `files` needs checked: each touched
    /// component, or the project itself when it has no components (or the
    /// change touches none of them and the project has commands of its own).
    pub fn touched(&self, files: &[String]) -> Vec<(String, ProjectConfig)> {
        if self.components.is_empty() {
            return vec![(String::new(), self.clone())];
        }
        let touched: Vec<(String, ProjectConfig)> = self
            .components
            .iter()
            .filter(|c| files.iter().any(|f| c.contains(f)))
            .map(|c| (c.name.clone(), self.component_view(c)))
            .collect();
        let has_own = !self.test_commands.is_empty() || !self.build_commands.is_empty();
        if touched.is_empty() && has_own {
            vec![(String::new(), self.clone())]
        } else {
            touched
        }
    }

    /// The project hidden tests and API calls run against: the project
    /// itself when it starts a service or CLI, else the first component that
    /// does. Hidden tests are written from the spec before any code exists,
    /// so the change cannot decide this.
    pub fn service_view(&self) -> ProjectConfig {
        if self.components.is_empty() || self.serve_command.is_some() || self.cli_command.is_some()
        {
            return self.clone();
        }
        let entry = self
            .entry_component
            .as_deref()
            .and_then(|n| self.components.iter().find(|c| c.name == n))
            .or_else(|| {
                self.components
                    .iter()
                    .find(|c| c.serve_command.is_some() || c.cli_command.is_some())
            })
            .or_else(|| self.components.first());
        let Some(entry) = entry else {
            return self.clone();
        };
        let mut view = self.component_view(entry);
        view.companions = self
            .components
            .iter()
            .filter(|c| {
                c.name != entry.name && c.serve_command.is_some() && c.companion != Some(false)
            })
            .map(|c| (c.name.clone(), self.component_view(c)))
            .collect();
        view
    }

    /// The component holding `file`, as a project (the deepest folder wins).
    pub fn for_file(&self, file: &str) -> ProjectConfig {
        self.components
            .iter()
            .filter(|c| c.contains(file))
            .max_by_key(|c| c.path.trim_matches('/').len())
            .map(|c| self.component_view(c))
            .unwrap_or_else(|| self.clone())
    }
}

/// A database, cache or broker started next to the tests.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ServiceConfig {
    /// Host name on the private network, e.g. `db`.
    pub name: String,
    pub image: String,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    /// Overrides the image's own command.
    #[serde(default)]
    pub command: Vec<String>,
    /// Shell command run inside the service until it succeeds. Known images
    /// (postgres, mysql, mariadb, redis, mongo, rabbitmq, elasticsearch)
    /// have one by default.
    #[serde(default)]
    pub ready: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum CoverageFormat {
    /// `coverage json` output.
    CoveragePy,
    /// Istanbul `coverage-final.json` (c8, nyc, jest, vitest).
    Istanbul,
    /// `cargo llvm-cov --json`.
    LlvmCov,
}

fn default_serve_port() -> u16 {
    8000
}

impl Default for ProjectConfig {
    fn default() -> Self {
        Self {
            languages: Vec::new(),
            test_commands: Vec::new(),
            build_commands: Vec::new(),
            lint_commands: Vec::new(),
            install_commands: Vec::new(),
            cli_command: None,
            serve_command: None,
            serve_port: default_serve_port(),
            coverage_command: None,
            coverage_report: None,
            coverage_format: None,
            team_language: TeamLanguage::default(),
            services: Vec::new(),
            compose_file: None,
            env: BTreeMap::new(),
            container_images: Vec::new(),
            components: Vec::new(),
            entry_component: None,
            companions: Vec::new(),
            shared_localhost: false,
        }
    }
}

/// The jobs a model can be given. Separate roles exist so that, for example,
/// the author of hidden tests can be required to differ from the coder.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    Coder,
    TestAuthor,
    ReviewerA,
    ReviewerB,
    /// Checks that a proof's assertion matches the requirement it cites.
    Judge,
    Triage,
    Summary,
}

impl Role {
    pub const ALL: [Role; 7] = [
        Role::Coder,
        Role::TestAuthor,
        Role::ReviewerA,
        Role::ReviewerB,
        Role::Judge,
        Role::Triage,
        Role::Summary,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Role::Coder => "coder",
            Role::TestAuthor => "test_author",
            Role::ReviewerA => "reviewer_a",
            Role::ReviewerB => "reviewer_b",
            Role::Judge => "judge",
            Role::Triage => "triage",
            Role::Summary => "summary",
        }
    }
}

impl std::fmt::Display for Role {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ProviderConfig {
    pub kind: ProviderKind,
    /// Defaults for a known OpenAI-compatible service: base URL, API key
    /// variable, token-limit field and JSON output mode. Settings written
    /// here override the preset.
    #[serde(default)]
    pub preset: Option<ProviderPreset>,
    pub model: String,
    #[serde(default)]
    pub roles: Vec<Role>,
    /// Overrides the provider's default endpoint, e.g. for a proxy or a local server.
    #[serde(default)]
    pub base_url: Option<String>,
    /// Name of the environment variable holding the API key. Keys never live in this file.
    #[serde(default)]
    pub api_key_env: Option<String>,
    #[serde(default = "default_max_output_tokens")]
    pub max_output_tokens: u32,
    #[serde(default = "default_request_timeout_secs")]
    pub timeout_secs: u64,
    /// Retries for transient HTTP failures (rate limits, overload), not for bad output.
    #[serde(default = "default_http_retries")]
    pub max_retries: u32,
    /// Ask the provider to enforce the JSON schema itself. Output is validated locally either way.
    #[serde(default)]
    pub native_structured_output: bool,
    #[serde(default)]
    pub anthropic: Option<AnthropicOptions>,
    #[serde(default)]
    pub openai: Option<OpenAiOptions>,
    #[serde(default)]
    pub claude_code: Option<ClaudeCodeOptions>,
}

fn default_max_output_tokens() -> u32 {
    8192
}
fn default_request_timeout_secs() -> u64 {
    600
}
fn default_http_retries() -> u32 {
    2
}

/// Known services behind the OpenAI chat completions API. Each one's defaults
/// follow its own documentation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ProviderPreset {
    /// OpenAI (`OPENAI_API_KEY`).
    Openai,
    /// Google Gemini through its OpenAI-compatible endpoint (`GEMINI_API_KEY`).
    Gemini,
    /// DeepSeek (`DEEPSEEK_API_KEY`); JSON object mode only.
    Deepseek,
    /// Moonshot Kimi, international endpoint (`MOONSHOT_API_KEY`).
    Kimi,
    /// OpenRouter (`OPENROUTER_API_KEY`).
    Openrouter,
    /// Local Ollama server; no key.
    Ollama,
    /// Local vLLM server (`vllm serve`, port 8000); no key.
    Vllm,
    /// Local LM Studio server; no key.
    Lmstudio,
}

/// How a provider is asked for JSON. Output is validated locally either way.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ResponseFormat {
    /// `response_format: {type: "json_schema"}`: the server follows the schema.
    JsonSchema,
    /// `response_format: {type: "json_object"}`: valid JSON, schema from the prompt.
    JsonObject,
    /// No `response_format`; the schema is in the prompt only.
    Prompt,
}

impl ProviderPreset {
    pub fn base_url(self) -> &'static str {
        match self {
            Self::Openai => "https://api.openai.com/v1",
            Self::Gemini => "https://generativelanguage.googleapis.com/v1beta/openai",
            Self::Deepseek => "https://api.deepseek.com",
            Self::Kimi => "https://api.moonshot.ai/v1",
            Self::Openrouter => "https://openrouter.ai/api/v1",
            Self::Ollama => "http://localhost:11434/v1",
            Self::Vllm => "http://localhost:8000/v1",
            Self::Lmstudio => "http://localhost:1234/v1",
        }
    }

    /// Local servers need no key.
    pub fn api_key_env(self) -> Option<&'static str> {
        match self {
            Self::Openai => Some("OPENAI_API_KEY"),
            Self::Gemini => Some("GEMINI_API_KEY"),
            Self::Deepseek => Some("DEEPSEEK_API_KEY"),
            Self::Kimi => Some("MOONSHOT_API_KEY"),
            Self::Openrouter => Some("OPENROUTER_API_KEY"),
            Self::Ollama | Self::Vllm | Self::Lmstudio => None,
        }
    }

    pub fn max_tokens_field(self) -> MaxTokensField {
        match self {
            // Both document max_tokens as deprecated in favour of max_completion_tokens.
            Self::Openai | Self::Kimi => MaxTokensField::MaxCompletionTokens,
            _ => MaxTokensField::MaxTokens,
        }
    }

    /// Only modes the service documents; otherwise the prompt carries the schema.
    pub fn response_format(self) -> ResponseFormat {
        match self {
            Self::Openai | Self::Kimi | Self::Openrouter | Self::Lmstudio => {
                ResponseFormat::JsonSchema
            }
            Self::Deepseek => ResponseFormat::JsonObject,
            Self::Gemini | Self::Ollama | Self::Vllm => ResponseFormat::Prompt,
        }
    }
}

impl ProviderConfig {
    pub fn effective_base_url(&self) -> Option<String> {
        self.base_url
            .clone()
            .or_else(|| self.preset.map(|p| p.base_url().to_owned()))
    }

    pub fn effective_api_key_env(&self) -> Option<String> {
        if self.kind == ProviderKind::ClaudeCode && self.api_key_env.is_none() {
            let auth = self
                .claude_code
                .as_ref()
                .map(|c| c.auth)
                .unwrap_or_default();
            return Some(
                match auth {
                    AgentAuth::ApiKey => "ANTHROPIC_API_KEY",
                    AgentAuth::Subscription => "CLAUDE_CODE_OAUTH_TOKEN",
                }
                .to_owned(),
            );
        }
        self.api_key_env
            .clone()
            .or_else(|| self.preset.and_then(|p| p.api_key_env().map(String::from)))
    }

    pub fn effective_max_tokens_field(&self) -> MaxTokensField {
        self.openai
            .as_ref()
            .and_then(|o| o.max_tokens_field)
            .or_else(|| self.preset.map(ProviderPreset::max_tokens_field))
            .unwrap_or_default()
    }

    /// `native_structured_output = true` without a preset or format means JSON schema mode.
    pub fn effective_response_format(&self) -> ResponseFormat {
        if let Some(f) = self.openai.as_ref().and_then(|o| o.response_format) {
            return f;
        }
        if self.native_structured_output {
            return ResponseFormat::JsonSchema;
        }
        self.preset
            .map(ProviderPreset::response_format)
            .unwrap_or(ResponseFormat::Prompt)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ProviderKind {
    /// Anthropic Messages API.
    Anthropic,
    /// Any server speaking the OpenAI chat completions API (OpenAI, vLLM, Ollama, LM Studio, OpenRouter).
    OpenaiCompatible,
    /// The Claude Code CLI, run headless in the sandbox with no tools, so
    /// review roles can use a Claude subscription. Options in `[providers.<name>.claude_code]`.
    ClaudeCode,
}

impl ProviderKind {
    /// Who serves the model: the Claude Code CLI calls the same API as
    /// `anthropic`, so the two count as one provider in independence checks.
    pub fn vendor(self) -> ProviderKind {
        match self {
            ProviderKind::ClaudeCode => ProviderKind::Anthropic,
            k => k,
        }
    }
}

/// How a `kind = "claude_code"` provider runs.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ClaudeCodeOptions {
    /// `api_key` (default, reads ANTHROPIC_API_KEY) or `subscription` (reads
    /// CLAUDE_CODE_OAUTH_TOKEN from `claude setup-token`; for your own use only).
    #[serde(default)]
    pub auth: AgentAuth,
    /// Image with the CLI; defaults to the published `attestmr-agent-claude` image.
    #[serde(default)]
    pub image: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AnthropicOptions {
    /// Value of the `anthropic-version` header.
    #[serde(default)]
    pub api_version: Option<String>,
    /// Required for organization-scoped keys.
    #[serde(default)]
    pub workspace_id: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct OpenAiOptions {
    /// Which request field carries the output limit. OpenAI deprecated `max_tokens`,
    /// but many local servers still only understand it.
    /// Defaults to the preset's choice, else `max_completion_tokens`.
    #[serde(default)]
    pub max_tokens_field: Option<MaxTokensField>,
    /// Defaults to the preset's choice, else the prompt alone.
    #[serde(default)]
    pub response_format: Option<ResponseFormat>,
    /// Role used for the system prompt. Newer OpenAI models prefer `developer`.
    #[serde(default)]
    pub system_role: SystemRole,
    #[serde(default)]
    pub temperature: Option<f32>,
    #[serde(default)]
    pub seed: Option<i64>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum MaxTokensField {
    #[default]
    MaxCompletionTokens,
    MaxTokens,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SystemRole {
    #[default]
    System,
    Developer,
}

/// USD per million tokens.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ModelPricing {
    pub input_per_mtok: f64,
    pub output_per_mtok: f64,
    #[serde(default)]
    pub cache_read_per_mtok: Option<f64>,
    #[serde(default)]
    pub cache_write_per_mtok: Option<f64>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ContainerRuntime {
    /// Docker if present, otherwise Podman.
    #[default]
    Auto,
    Docker,
    Podman,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SandboxConfig {
    #[serde(default)]
    pub runtime: ContainerRuntime,
    /// Base image per language.
    #[serde(default = "default_images")]
    pub images: BTreeMap<Language, String>,
    #[serde(default = "default_cpus")]
    pub cpus: f64,
    #[serde(default = "default_memory_mb")]
    pub memory_mb: u64,
    #[serde(default = "default_pids_limit")]
    pub pids_limit: u64,
    #[serde(default = "default_timeout_secs")]
    pub timeout_secs: u64,
    /// Bytes kept from each of stdout and stderr.
    #[serde(default = "default_output_limit")]
    pub output_limit_bytes: usize,
    #[serde(default = "default_tmpfs_mb")]
    pub tmpfs_mb: u64,
    /// Hosts reachable from dependency-installation steps. Everything else stays blocked.
    #[serde(default = "default_registries")]
    pub registries: Vec<String>,
    /// Image that runs the egress proxy for allow-listed network steps; the
    /// attestmr image of this release by default. Empty turns those steps off.
    #[serde(default = "default_egress_image", deserialize_with = "empty_is_none")]
    pub egress_proxy_image: Option<String>,
    /// Keep package caches (pip, uv, npm, Maven, Gradle, Composer, Go) between
    /// runs under the data directory, keyed by the image, the install command
    /// and every manifest and lock file. Entries are written once and never
    /// changed. Code that runs during installation can write into the entry
    /// its run creates, so turn this on where merge requests come from
    /// people the team trusts.
    #[serde(default)]
    pub dependency_cache: bool,
}

fn default_images() -> BTreeMap<Language, String> {
    crate::languages::PROFILES
        .iter()
        .map(|p| (p.language, p.image.to_owned()))
        .collect()
}
fn default_cpus() -> f64 {
    2.0
}
fn default_memory_mb() -> u64 {
    4096
}
fn default_pids_limit() -> u64 {
    512
}
fn default_timeout_secs() -> u64 {
    900
}
fn default_output_limit() -> usize {
    256 * 1024
}
fn default_tmpfs_mb() -> u64 {
    1024
}
fn default_registries() -> Vec<String> {
    let mut hosts: Vec<String> = Vec::new();
    for p in crate::languages::PROFILES {
        for h in p.registries {
            if !hosts.iter().any(|x| x == h) {
                hosts.push((*h).to_owned());
            }
        }
    }
    hosts
}

impl Default for SandboxConfig {
    fn default() -> Self {
        Self {
            runtime: ContainerRuntime::default(),
            images: default_images(),
            cpus: default_cpus(),
            memory_mb: default_memory_mb(),
            pids_limit: default_pids_limit(),
            timeout_secs: default_timeout_secs(),
            output_limit_bytes: default_output_limit(),
            tmpfs_mb: default_tmpfs_mb(),
            registries: default_registries(),
            egress_proxy_image: default_egress_image(),
            dependency_cache: false,
        }
    }
}

/// Incident memory: past incidents and bug fixes shown to reviewers.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MemoryConfig {
    /// Folders (relative to the repository) with postmortems or incident write-ups.
    #[serde(default = "default_postmortem_dirs")]
    pub postmortem_dirs: Vec<String>,
    /// How many bug-fix commits to index, newest first.
    #[serde(default = "default_fix_commits")]
    pub max_fix_commits: usize,
    /// Matches shown to reviewers per change.
    #[serde(default = "default_memory_hits")]
    pub max_notes: usize,
    /// Semantic search next to the keyword index, through an OpenAI-compatible
    /// `/embeddings` endpoint (OpenAI, Gemini, Ollama, vLLM, ...). Indexing
    /// sends postmortem and commit text to that endpoint; use a local one if
    /// that text must stay in-house.
    #[serde(default)]
    pub embeddings: Option<EmbeddingsConfig>,
}

/// Calls to the running service that show a breaking API change.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ApiPolicy {
    /// Headers every old-client call sends, for endpoints behind
    /// authentication. Values name environment variables holding test
    /// credentials (`env:NAME`), so no secret lives in this file; the values
    /// reach only the sandbox and are redacted from all output.
    #[serde(default)]
    pub headers: BTreeMap<String, String>,
}

/// Timing changed functions on the old and new code.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PerformancePolicy {
    #[serde(default)]
    pub enabled: bool,
    /// Hot paths: only changed files matching these globs are timed (all when empty).
    #[serde(default)]
    pub paths: Vec<String>,
    /// A measured slowdown blocks the merge request instead of only being reported.
    #[serde(default)]
    pub block: bool,
}

/// A rule of the team's own: when its condition holds for a change, its
/// requirements must too.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PolicyRule {
    pub name: String,
    /// Applies when a changed file matches one of these globs.
    #[serde(default)]
    pub paths: Vec<String>,
    /// Applies when the change adds or upgrades a dependency.
    #[serde(default)]
    pub new_dependency: bool,
    /// Applies when the change touches migration files.
    #[serde(default)]
    pub migrations: bool,
    /// Requires this many merge request approvals.
    #[serde(default)]
    pub approvals: u32,
    /// Only approvals by these users count (empty: anyone).
    #[serde(default)]
    pub approvers: Vec<String>,
    /// New dependencies must have one of these licences (SPDX ids).
    #[serde(default)]
    pub licenses: Vec<String>,
    /// Migrations must be reversible: no IRREVERSIBLE finding and, when
    /// proven, a clean round trip.
    #[serde(default)]
    pub rollback: bool,
}

/// Database migrations: static rules always; with `database` set, new SQL
/// migrations are also run up and down on a real database in the sandbox.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MigrationPolicy {
    /// `postgres`, `mysql` (also for MariaDB), `sqlserver` or `sqlite` to prove migrations
    /// on that database. Unset: static rules only, since SQL written for one
    /// database fails on another for the wrong reason.
    #[serde(default)]
    pub database: Option<String>,
    /// Image of the database server (for SQLite, any image with Python).
    /// Default: postgres:16-alpine, mysql:8.4, python:3.12-slim or
    /// mcr.microsoft.com/mssql/server:2022-latest.
    #[serde(default)]
    pub image: Option<String>,
    /// Accept the licence of a database whose image requires it (the SQL
    /// Server Developer Edition terms). Without it, SQL Server migrations
    /// get the static rules only.
    #[serde(default)]
    pub accept_license: bool,
}

/// For organisations that cannot send code outside their network.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PrivacyConfig {
    /// Refuse any configuration, and any connection at run time, that would
    /// reach a host outside the private network: model servers, the forge,
    /// package mirrors and agent endpoints must all be internal.
    #[serde(default)]
    pub air_gapped: bool,
    /// Internal hosts with public-looking names (`llm.acme.com.bd`, or
    /// `*.mirror.acme.com`). Loopback, private addresses, single-label names
    /// and .internal/.local/.corp/.lan names are private already.
    #[serde(default)]
    pub allowed_hosts: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct EmbeddingsConfig {
    /// A `[providers.<name>]` entry of kind `openai_compatible`; its base URL
    /// and key are used. It needs no roles.
    pub provider: String,
    /// Embedding model, e.g. `text-embedding-3-small` or `nomic-embed-text`.
    pub model: String,
    /// Texts per request.
    #[serde(default = "default_embed_batch")]
    pub batch: usize,
}

fn default_egress_image() -> Option<String> {
    Some(format!(
        "ghcr.io/neuroxyz/attestmr:{}",
        env!("CARGO_PKG_VERSION")
    ))
}

fn empty_is_none<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<String>, D::Error> {
    let v = Option::<String>::deserialize(d)?;
    Ok(v.filter(|s| !s.trim().is_empty()))
}

fn default_embed_batch() -> usize {
    64
}

fn default_postmortem_dirs() -> Vec<String> {
    [
        "docs/postmortems",
        "docs/incidents",
        "postmortems",
        "incidents",
    ]
    .map(str::to_owned)
    .to_vec()
}
fn default_fix_commits() -> usize {
    2000
}
fn default_memory_hits() -> usize {
    8
}

impl Default for MemoryConfig {
    fn default() -> Self {
        Self {
            postmortem_dirs: default_postmortem_dirs(),
            max_fix_commits: default_fix_commits(),
            max_notes: default_memory_hits(),
            embeddings: None,
        }
    }
}

/// Scanners, package checks and the security gate.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SecurityConfig {
    /// Image per scanner. A scanner without an image is not run.
    #[serde(default = "default_scanner_images")]
    pub images: BTreeMap<String, String>,
    /// Semgrep rulesets (registry names or paths inside the repository).
    #[serde(default = "default_semgrep_configs")]
    pub semgrep_configs: Vec<String>,
    /// Hosts each scanner may reach. Scanners not listed run with the network off.
    #[serde(default = "default_scanner_hosts")]
    pub hosts: BTreeMap<String, Vec<String>>,
    /// Module search path for eslint-plugin-security in the eslint image.
    #[serde(default = "default_node_path")]
    pub eslint_node_path: String,
    /// Severities that block the MR; others only warn.
    #[serde(default = "default_block")]
    pub block_severities: Vec<String>,
    /// Findings dropped by rule, with the reason shown in the report.
    #[serde(default)]
    pub dismiss: Vec<DismissRule>,
    /// Licenses new dependencies may use (SPDX ids).
    #[serde(default = "default_license_allow")]
    pub license_allow: Vec<String>,
    /// Packages younger than this are flagged.
    #[serde(default = "default_min_age_days")]
    pub min_package_age_days: u32,
    /// Base URLs of the package registries; overridable for mirrors and tests.
    #[serde(default)]
    pub registry_urls: BTreeMap<String, String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DismissRule {
    #[serde(default)]
    pub tool: Option<String>,
    #[serde(default)]
    pub rule: Option<String>,
    /// Glob of paths the rule applies to.
    #[serde(default)]
    pub path: Option<String>,
    pub reason: String,
}

fn default_scanner_images() -> BTreeMap<String, String> {
    BTreeMap::from([
        ("semgrep".to_owned(), "semgrep/semgrep:latest".to_owned()),
        (
            "gitleaks".to_owned(),
            "zricethezav/gitleaks:latest".to_owned(),
        ),
        (
            "osv-scanner".to_owned(),
            "ghcr.io/google/osv-scanner:latest".to_owned(),
        ),
    ])
}
fn default_semgrep_configs() -> Vec<String> {
    vec!["p/default".to_owned()]
}
fn default_scanner_hosts() -> BTreeMap<String, Vec<String>> {
    BTreeMap::from([
        ("semgrep".to_owned(), vec!["semgrep.dev".to_owned()]),
        ("osv-scanner".to_owned(), vec!["api.osv.dev".to_owned()]),
        ("cargo-audit".to_owned(), vec!["github.com".to_owned()]),
    ])
}
fn default_node_path() -> String {
    "/usr/local/lib/node_modules".to_owned()
}
fn default_block() -> Vec<String> {
    vec!["critical".to_owned(), "high".to_owned()]
}
fn default_license_allow() -> Vec<String> {
    [
        "MIT",
        "Apache-2.0",
        "BSD-2-Clause",
        "BSD-3-Clause",
        "ISC",
        "0BSD",
        "Unlicense",
        "Zlib",
        "MPL-2.0",
        "Python-2.0",
        "PSF-2.0",
    ]
    .map(str::to_owned)
    .to_vec()
}
fn default_min_age_days() -> u32 {
    30
}

impl Default for SecurityConfig {
    fn default() -> Self {
        Self {
            images: default_scanner_images(),
            semgrep_configs: default_semgrep_configs(),
            hosts: default_scanner_hosts(),
            eslint_node_path: default_node_path(),
            block_severities: default_block(),
            dismiss: Vec::new(),
            license_allow: default_license_allow(),
            min_package_age_days: default_min_age_days(),
            registry_urls: BTreeMap::new(),
        }
    }
}

/// Coding agents AttestMR drives. AttestMR has no coding agent of its own.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct WorkersConfig {
    /// Name of the agent in `agents` used for coding.
    #[serde(default)]
    pub default: Option<String>,
    #[serde(default)]
    pub agents: BTreeMap<String, AgentConfig>,
    /// Identity for commits made on the work branch.
    #[serde(default = "default_bot_name")]
    pub bot_name: String,
    #[serde(default = "default_bot_email")]
    pub bot_email: String,
    /// Keep worktrees after the run for inspection.
    #[serde(default)]
    pub keep_worktrees: bool,
    /// Binary files larger than this are rejected.
    #[serde(default = "default_max_binary_kb")]
    pub max_binary_kb: u64,
}

fn default_bot_name() -> String {
    "AttestMR".to_owned()
}
fn default_bot_email() -> String {
    "attestmr@localhost".to_owned()
}
fn default_max_binary_kb() -> u64 {
    256
}

impl Default for WorkersConfig {
    fn default() -> Self {
        Self {
            default: None,
            agents: BTreeMap::new(),
            bot_name: default_bot_name(),
            bot_email: default_bot_email(),
            keep_worktrees: false,
            max_binary_kb: default_max_binary_kb(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum AgentKind {
    ClaudeCode,
    Codex,
    Opencode,
    /// Google's Gemini CLI; use the agent image in docker/agents.
    GeminiCli,
    /// Any CLI, configured as a command template.
    Command,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AgentConfig {
    pub kind: AgentKind,
    /// Container image with the agent CLI installed.
    pub image: String,
    /// Model id passed to the agent; also used to keep the hidden-test author independent.
    #[serde(default)]
    pub model: Option<String>,
    /// Environment variable with the agent's API key; passed into the sandbox for this step only.
    #[serde(default)]
    pub api_key_env: Option<String>,
    /// Hosts the agent may reach (its model API). Package registries are added from [sandbox].
    #[serde(default)]
    pub endpoints: Vec<String>,
    #[serde(default = "default_agent_timeout")]
    pub timeout_secs: u64,
    #[serde(default)]
    pub max_turns: Option<u32>,
    /// Spend cap passed to agents that support one.
    #[serde(default)]
    pub max_budget_usd: Option<f64>,
    /// For `command`: argv template. Placeholders: {task_file}, {workdir}, {model}.
    #[serde(default)]
    pub command: Vec<String>,
    /// Codex only: value for `--sandbox`.
    #[serde(default)]
    pub codex_sandbox: Option<String>,
    /// Claude Code only: `api_key` (default) or `subscription`. Subscription
    /// mode reads a token from `claude setup-token` (in `api_key_env`,
    /// default `CLAUDE_CODE_OAUTH_TOKEN`) and runs with the repository's own
    /// Claude Code settings, hooks, MCP servers and CLAUDE.md turned off.
    #[serde(default)]
    pub auth: AgentAuth,
    /// OpenCode only: merged into its config file, e.g. a `provider` block for
    /// a local or custom endpoint. Permission and update settings stay AttestMR's.
    #[serde(default)]
    pub opencode_config: Option<serde_json::Value>,
}

fn default_agent_timeout() -> u64 {
    3600
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum AgentAuth {
    /// An API key from the provider's console.
    #[default]
    ApiKey,
    /// A Claude subscription token for your own use; see the worker docs for the terms.
    Subscription,
}

impl AgentConfig {
    /// The host variable the agent's credential is read from.
    pub fn credential_env(&self) -> Option<String> {
        match (self.auth, &self.api_key_env) {
            (_, Some(v)) => Some(v.clone()),
            (AgentAuth::Subscription, None) => Some("CLAUDE_CODE_OAUTH_TOKEN".into()),
            (AgentAuth::ApiKey, None) => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct IngestConfig {
    /// Image with `pdftotext` (poppler-utils). PDFs are converted inside the sandbox
    /// when set; otherwise a built-in Rust extractor is used.
    #[serde(default)]
    pub pdf_image: Option<String>,
    /// Larger documents are refused.
    #[serde(default = "default_max_document_mb")]
    pub max_document_mb: u64,
}

fn default_max_document_mb() -> u64 {
    20
}

impl Default for IngestConfig {
    fn default() -> Self {
        Self {
            pdf_image: None,
            max_document_mb: default_max_document_mb(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ForgeKind {
    Github,
    Gitlab,
    /// Bitbucket Cloud.
    Bitbucket,
    /// Azure DevOps Services or Server.
    AzureDevops,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ForgeConfig {
    pub kind: ForgeKind,
    /// API base URL for self-hosted instances; defaults to the public service.
    #[serde(default)]
    pub base_url: Option<String>,
    /// `owner/repo` on GitHub, `group/project` on GitLab, `workspace/repo` on
    /// Bitbucket, `organization/project/repository` on Azure DevOps.
    pub project: String,
    /// Environment variable with a token: a GitHub PAT, a GitLab project or group
    /// token, a Bitbucket access token, or an Azure DevOps personal access token.
    #[serde(default)]
    pub token_env: Option<String>,
    /// GitHub App authentication, used instead of `token_env` when set.
    #[serde(default)]
    pub github_app: Option<GithubAppConfig>,
    /// Environment variable with the webhook secret (GitHub HMAC key or GitLab secret token).
    #[serde(default)]
    pub webhook_secret_env: Option<String>,
    /// AttestMR's own forge account; its comments are never treated as commands.
    #[serde(default)]
    pub bot_username: Option<String>,
    /// Link to a run's event log in reports, with `{run}` for the run id
    /// (e.g. `https://attestmr.example.com/runs/{run}`).
    #[serde(default)]
    pub run_url: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GithubAppConfig {
    /// The app's client ID (recommended by GitHub) or numeric app ID.
    pub client_id: String,
    /// Environment variable holding the app's PEM private key.
    pub private_key_env: String,
    /// Looked up from the repository when not set.
    #[serde(default)]
    pub installation_id: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PolicyConfig {
    #[serde(default)]
    pub budgets: BudgetConfig,
    #[serde(default)]
    pub migrations: MigrationPolicy,
    #[serde(default)]
    pub performance: PerformancePolicy,
    #[serde(default)]
    pub api: ApiPolicy,
    /// The team's own rules, enforced on every run and exported as evidence.
    #[serde(default)]
    pub rules: Vec<PolicyRule>,
    /// Run everything but block nothing: no inline comments, a passing
    /// commit status that says what would have blocked, and the merge
    /// request left as a draft. For trying AttestMR out before trusting it.
    #[serde(default)]
    pub shadow: bool,
    /// Risk-based routing: the rule with the highest `min_score` at or below
    /// the change's risk score decides review depth and approvers.
    #[serde(default = "default_routing")]
    pub routing: Vec<RouteRule>,
    /// Users or groups allowed to approve specs.
    #[serde(default)]
    pub spec_approvers: Vec<String>,
    /// Users or groups always requested as MR approvers.
    #[serde(default)]
    pub required_approvers: Vec<String>,
    #[serde(default)]
    pub hidden_tests: HiddenTestPolicy,
    #[serde(default)]
    pub quality: QualityPolicy,
    #[serde(default)]
    pub cheating: CheatingPolicy,
    #[serde(default)]
    pub mutation: MutationPolicy,
    #[serde(default)]
    pub review: ReviewPolicy,
    #[serde(default)]
    pub learn: LearnPolicy,
}

/// What AttestMR may change on its own from reviewer verdicts. Every change
/// is logged as an event and shown in the report.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct LearnPolicy {
    /// Apply learned policies at all.
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// Accepted plus dismissed verdicts a cell needs before it counts.
    #[serde(default = "default_min_verdicts")]
    pub min_verdicts: u32,
    /// Unproven (AGREED) findings of a category are muted when the upper
    /// bound of its 95% precision interval is below this. PROVEN findings are
    /// never muted automatically.
    #[serde(default = "default_mute_upper_bound")]
    pub mute_upper_bound: f64,
    /// With a single-reviewer route for medium risk, use the reviewer whose
    /// model has the higher precision on this repository.
    #[serde(default = "default_true")]
    pub prefer_precise_reviewer: bool,
    /// Similar dismissal reasons needed to propose a repository convention.
    #[serde(default = "default_convention_min")]
    pub convention_min_dismissals: u32,
}

impl Default for LearnPolicy {
    fn default() -> Self {
        Self {
            enabled: true,
            min_verdicts: default_min_verdicts(),
            mute_upper_bound: default_mute_upper_bound(),
            prefer_precise_reviewer: true,
            convention_min_dismissals: default_convention_min(),
        }
    }
}

fn default_true() -> bool {
    true
}

fn default_min_verdicts() -> u32 {
    10
}

fn default_mute_upper_bound() -> f64 {
    0.5
}

fn default_convention_min() -> u32 {
    3
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ReviewPolicy {
    /// Rounds of "fix the proven findings, then review again".
    #[serde(default = "default_fix_loops")]
    pub max_fix_loops: u32,
    /// Add verified proof tests to the MR as regression tests, in a separate commit.
    #[serde(default)]
    pub add_regression_tests: bool,
    /// Characters of related code (definitions and callers) given to reviewers.
    #[serde(default = "default_context_budget")]
    pub context_budget_chars: usize,
    /// Each proof runs this many times; inconsistent results mean flaky, rejected.
    #[serde(default = "default_proof_runs")]
    pub proof_runs: u32,
    /// Share of runs (0 to 1) that also get a canary: a known bug planted in
    /// a copy of the change, to measure whether the reviewers catch it. Each
    /// canary costs one more review. Results show in `attestmr stats`.
    #[serde(default)]
    pub canary_rate: f64,
    /// After a push, review again only the files whose change differs from
    /// the last review of the same branch; findings elsewhere carry over.
    #[serde(default = "default_true")]
    pub incremental: bool,
    /// A diff larger than this (in characters) is reviewed in parts, one
    /// per component or top-level folder, and the findings are merged.
    #[serde(default = "default_max_diff_chars")]
    pub max_diff_chars: usize,
    /// Files the reviewers skip, as globs, on top of lock files, vendored
    /// and build folders, minified bundles and files marked as generated.
    /// They are still built, tested and scanned.
    #[serde(default)]
    pub ignore: Vec<String>,
    /// Review every merge request AttestMR did not open, on opening and on
    /// every push, when `attestmr ci-event` runs in its CI (review mode).
    #[serde(default)]
    pub review_merge_requests: bool,
    /// Review draft merge requests too.
    #[serde(default)]
    pub review_drafts: bool,
}

fn default_max_diff_chars() -> usize {
    120_000
}

fn default_fix_loops() -> u32 {
    2
}
fn default_context_budget() -> usize {
    24_000
}
fn default_proof_runs() -> u32 {
    3
}

impl Default for ReviewPolicy {
    fn default() -> Self {
        Self {
            max_fix_loops: default_fix_loops(),
            add_regression_tests: false,
            context_budget_chars: default_context_budget(),
            proof_runs: default_proof_runs(),
            canary_rate: 0.0,
            incremental: true,
            max_diff_chars: default_max_diff_chars(),
            ignore: Vec::new(),
            review_merge_requests: false,
            review_drafts: false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MutationPolicy {
    /// Run mutation testing on every run. Risk routing can also require it.
    #[serde(default)]
    pub enabled: bool,
    /// Time box for each mutation run (visible and hidden tests run separately).
    #[serde(default = "default_mutation_timeout")]
    pub timeout_secs: u64,
    /// Above this many changed lines, a deterministic sample is mutated and the report says so.
    #[serde(default = "default_mutation_lines")]
    pub max_changed_lines: usize,
    /// Which tests run against each mutant: the ones related to the changed
    /// code (test classes or files that name it, the changed Go packages,
    /// Jest's and Vitest's related tests), or the whole suite. A large
    /// suite run once per mutant takes hours; related tests are the ones
    /// that should catch it.
    #[serde(default)]
    pub scope: MutationScope,
    /// Put back each business rule the change alters (a threshold, a
    /// boundary, a check, an effect) one at a time and run the related
    /// tests, to show which changed rules no test notices. Runs even when
    /// mutation testing is off; needs `test_commands`.
    #[serde(default = "default_true")]
    pub rules: bool,
    /// Mutants and rules tested at once, each in its own copy of the
    /// checkout with its own services. Raise it only when the tests use one
    /// core and the machine has spare ones: a suite that already uses every
    /// core (pytest-xdist, Maven forks) runs slower side by side.
    #[serde(default = "default_mutation_parallel")]
    pub parallel: usize,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum MutationScope {
    #[default]
    Related,
    All,
}

fn default_mutation_timeout() -> u64 {
    1800
}
fn default_mutation_lines() -> usize {
    300
}
fn default_mutation_parallel() -> usize {
    1
}

impl Default for MutationPolicy {
    fn default() -> Self {
        Self {
            enabled: false,
            timeout_secs: default_mutation_timeout(),
            max_changed_lines: default_mutation_lines(),
            scope: MutationScope::default(),
            rules: true,
            parallel: default_mutation_parallel(),
        }
    }
}

#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum FindingSeverity {
    Low,
    Medium,
    #[default]
    High,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CheatingPolicy {
    /// Run the test-integrity (cheating) detector. Off only for ablation studies.
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// Severity per finding kind, e.g. `{ ERROR_SWALLOWED = "high" }`.
    #[serde(default)]
    pub severity: BTreeMap<String, FindingSeverity>,
    /// Findings at or above this severity keep the MR from being marked ready.
    #[serde(default)]
    pub block_at: FindingSeverity,
}

impl Default for CheatingPolicy {
    fn default() -> Self {
        Self {
            enabled: true,
            severity: BTreeMap::new(),
            block_at: FindingSeverity::default(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct QualityPolicy {
    /// Below this share of covered changed lines, the coder is asked to add tests.
    #[serde(default = "default_min_coverage")]
    pub min_changed_line_coverage: f64,
    /// How many times the coder is asked to add missing tests.
    #[serde(default = "default_add_tests_attempts")]
    pub add_tests_attempts: u32,
    /// `all` runs the whole test suite of each touched component; `related`
    /// runs only the tests that name the changed code (Maven, Gradle,
    /// `go test`, pytest, Jest, Vitest), for suites too slow to run on every
    /// push. Unrecognised runners run everything.
    #[serde(default = "default_test_scope")]
    pub test_scope: MutationScope,
}

fn default_test_scope() -> MutationScope {
    MutationScope::All
}

fn default_min_coverage() -> f64 {
    0.8
}
fn default_add_tests_attempts() -> u32 {
    1
}

impl Default for QualityPolicy {
    fn default() -> Self {
        Self {
            min_changed_line_coverage: default_min_coverage(),
            add_tests_attempts: default_add_tests_attempts(),
            test_scope: default_test_scope(),
        }
    }
}

impl Default for PolicyConfig {
    fn default() -> Self {
        Self {
            budgets: BudgetConfig::default(),
            shadow: false,
            migrations: MigrationPolicy::default(),
            performance: PerformancePolicy::default(),
            api: ApiPolicy::default(),
            rules: Vec::new(),
            routing: default_routing(),
            spec_approvers: Vec::new(),
            required_approvers: Vec::new(),
            hidden_tests: HiddenTestPolicy::default(),
            quality: QualityPolicy::default(),
            cheating: CheatingPolicy::default(),
            mutation: MutationPolicy::default(),
            review: ReviewPolicy::default(),
            learn: LearnPolicy::default(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct HiddenTestPolicy {
    /// Write and run hidden acceptance tests. Turning this off removes the
    /// strongest check on whether requirements are met; it exists for
    /// ablation studies and repositories without a supported test framework.
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// Coder attempts after the first when hidden tests fail.
    #[serde(default = "default_hidden_retries")]
    pub max_retries: u32,
    /// Allow the test author to be the same model as the coder. Weakens the exam:
    /// a model tends to share blind spots with itself.
    #[serde(default)]
    pub allow_same_model: bool,
    /// After a human approves the MR, propose a follow-up commit adding the hidden
    /// tests to the repository as a permanent acceptance suite.
    #[serde(default)]
    pub publish_after_approval: bool,
    /// Environment variable holding the age identity that seals hidden tests.
    #[serde(default = "default_seal_key_env")]
    pub seal_key_env: String,
    /// Before sealing, have the `judge` model check that each test checks
    /// what its criterion says. Unfaithful tests are rewritten once, then
    /// dropped. Needs a provider with the judge role; skipped without one.
    #[serde(default = "yes")]
    pub judge_tests: bool,
}

fn default_hidden_retries() -> u32 {
    2
}

fn yes() -> bool {
    true
}

fn default_seal_key_env() -> String {
    "ATTESTMR_SEAL_KEY".to_owned()
}

impl Default for HiddenTestPolicy {
    fn default() -> Self {
        Self {
            enabled: true,
            max_retries: default_hidden_retries(),
            allow_same_model: false,
            publish_after_approval: false,
            seal_key_env: default_seal_key_env(),
            judge_tests: true,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct BudgetConfig {
    /// Hard limit for all model calls in one run. `None` means unlimited.
    #[serde(default)]
    pub max_usd_per_run: Option<Usd>,
    /// Optional tighter limits for single steps.
    #[serde(default)]
    pub max_usd_per_step: BTreeMap<StepKind, Usd>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RouteRule {
    pub name: String,
    /// Inclusive lower bound of the risk score (0-100).
    pub min_score: u8,
    /// Blind reviewers: 1 or 2. Two reviewers debate.
    pub reviewers: u8,
    /// Use the judge role to check proofs against requirements.
    #[serde(default)]
    pub judge: bool,
    #[serde(default)]
    pub mutation_required: bool,
    /// Approvers to request; "codeowners" expands to the owners of changed files.
    #[serde(default)]
    pub approvers: Vec<String>,
}

fn default_routing() -> Vec<RouteRule> {
    vec![
        RouteRule {
            name: "low".into(),
            min_score: 0,
            reviewers: 1,
            judge: false,
            mutation_required: false,
            approvers: vec![],
        },
        RouteRule {
            name: "medium".into(),
            min_score: 30,
            reviewers: 2,
            judge: false,
            mutation_required: false,
            approvers: vec![],
        },
        RouteRule {
            name: "high".into(),
            min_score: 70,
            reviewers: 2,
            judge: true,
            mutation_required: true,
            approvers: vec!["codeowners".into()],
        },
    ]
}

impl PolicyConfig {
    /// The routing rule for a risk score.
    pub fn route(&self, score: u32) -> Option<&RouteRule> {
        self.routing
            .iter()
            .filter(|r| u32::from(r.min_score) <= score)
            .max_by_key(|r| r.min_score)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PathsConfig {
    /// Globs the coder may change. Anything else is rejected after the worker exits.
    #[serde(default = "default_allowed")]
    pub allowed: Vec<String>,
    /// Globs that raise the risk score (auth, payments, migrations, ...).
    #[serde(default)]
    pub sensitive: Vec<String>,
}

fn default_allowed() -> Vec<String> {
    vec!["**".to_owned()]
}

impl Default for PathsConfig {
    fn default() -> Self {
        Self {
            allowed: default_allowed(),
            sensitive: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct StorageConfig {
    /// `sqlite://...` or `postgres://...`. Defaults to SQLite in the data directory.
    /// Can also be set with ATTESTMR_DATABASE_URL, which keeps credentials out of the file.
    #[serde(default)]
    pub database_url: Option<String>,
    /// Where events, hidden tests and transcripts live. Must be outside the repository.
    #[serde(default)]
    pub data_dir: Option<PathBuf>,
}

impl Config {
    pub fn from_toml(text: &str) -> Result<Self, CoreError> {
        let mut config: Config =
            toml::from_str(text).map_err(|e| CoreError::Config(e.to_string()))?;
        // Images set in the file override the defaults one language at a
        // time; languages left out keep their default image.
        for (lang, image) in default_images() {
            config.sandbox.images.entry(lang).or_insert(image);
        }
        config.validate()?;
        Ok(config)
    }

    pub fn load(path: &Path) -> Result<Self, CoreError> {
        let text = std::fs::read_to_string(path).map_err(|source| CoreError::Io {
            path: path.to_owned(),
            source,
        })?;
        Self::from_toml(&text).map_err(|e| CoreError::Config(format!("{}: {e}", path.display())))
    }

    /// Checks that can't be expressed in the type system.
    pub fn validate(&self) -> Result<(), CoreError> {
        let mut seen: BTreeMap<Role, &str> = BTreeMap::new();
        for (name, provider) in &self.providers {
            if provider.model.trim().is_empty() {
                return Err(CoreError::Config(format!(
                    "provider {name}: model is empty"
                )));
            }
            if provider.claude_code.is_some() && provider.kind != ProviderKind::ClaudeCode {
                return Err(CoreError::Config(format!(
                    "provider {name}: [claude_code] options are for kind = \"claude_code\""
                )));
            }
            if provider.preset.is_some() && provider.kind != ProviderKind::OpenaiCompatible {
                return Err(CoreError::Config(format!(
                    "provider {name}: presets are for kind = \"openai_compatible\""
                )));
            }
            for role in &provider.roles {
                if let Some(other) = seen.insert(*role, name) {
                    return Err(CoreError::Config(format!(
                        "role {role} is assigned to both providers {other} and {name}"
                    )));
                }
            }
        }
        if let Some(d) = &self.workers.default {
            if !self.workers.agents.contains_key(d) {
                return Err(CoreError::Config(format!(
                    "workers.default names unknown agent {d:?}"
                )));
            }
        }
        if self.privacy.air_gapped {
            let public = crate::privacy::public_hosts(self);
            if !public.is_empty() {
                // Grouped per setting: the default registry list alone has dozens of hosts.
                let mut grouped: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
                for (what, host) in &public {
                    grouped
                        .entry(what.as_str())
                        .or_default()
                        .push(host.as_str());
                }
                let list: Vec<String> = grouped
                    .iter()
                    .map(|(what, hosts)| {
                        let shown: Vec<&str> = hosts.iter().take(3).copied().collect();
                        let more = if hosts.len() > 3 {
                            format!(" and {} more", hosts.len() - 3)
                        } else {
                            String::new()
                        };
                        format!("{what} ({}{more})", shown.join(", "))
                    })
                    .collect();
                return Err(CoreError::Config(format!(
                    "privacy.air_gapped is on, but these would leave the private network: {}. Point them at internal hosts, or list internal hosts in privacy.allowed_hosts.",
                    list.join("; ")
                )));
            }
        }
        if !(0.0..=1.0).contains(&self.policy.review.canary_rate) {
            return Err(CoreError::Config(
                "policy.review.canary_rate must be between 0 and 1".into(),
            ));
        }
        if let Some(db) = &self.policy.migrations.database {
            if db != "postgres" {
                return Err(CoreError::Config(format!(
                    "policy.migrations.database = {db:?}: only \"postgres\" can be proven so far; leave it unset for static checks"
                )));
            }
        }
        if let Some(e) = &self.memory.embeddings {
            match self.providers.get(&e.provider) {
                None => {
                    return Err(CoreError::Config(format!(
                        "memory.embeddings.provider: no [providers.{}]",
                        e.provider
                    )))
                }
                Some(p) if p.kind != ProviderKind::OpenaiCompatible => {
                    return Err(CoreError::Config(format!(
                        "memory.embeddings.provider: [providers.{}] must be kind = \"openai_compatible\"",
                        e.provider
                    )))
                }
                Some(_) => {}
            }
            if e.batch == 0 {
                return Err(CoreError::Config(
                    "memory.embeddings.batch must be at least 1".into(),
                ));
            }
        }
        for (name, a) in &self.workers.agents {
            if a.auth == AgentAuth::Subscription {
                if a.kind != AgentKind::ClaudeCode {
                    return Err(CoreError::Config(format!(
                        "workers.agents.{name}: auth = \"subscription\" is only for kind = \"claude_code\""
                    )));
                }
                // In headless runs an API key always wins over the subscription token.
                if a.api_key_env.as_deref() == Some("ANTHROPIC_API_KEY") {
                    return Err(CoreError::Config(format!(
                        "workers.agents.{name}: subscription auth reads a `claude setup-token` token; set api_key_env to the variable holding it (default CLAUDE_CODE_OAUTH_TOKEN), not ANTHROPIC_API_KEY"
                    )));
                }
            }
            if a.opencode_config.is_some() && a.kind != AgentKind::Opencode {
                return Err(CoreError::Config(format!(
                    "workers.agents.{name}: opencode_config is only for kind = \"opencode\""
                )));
            }
            if a.kind == AgentKind::Command && a.command.is_empty() {
                return Err(CoreError::Config(format!(
                    "workers.agents.{name}: kind \"command\" needs a command template"
                )));
            }
        }
        let routing = &self.policy.routing;
        if routing.is_empty() || !routing.iter().any(|r| r.min_score == 0) {
            return Err(CoreError::Config(
                "policy.routing needs a rule with min_score = 0".to_owned(),
            ));
        }
        if let Some(r) = routing
            .iter()
            .find(|r| r.min_score > 100 || !(1..=2).contains(&r.reviewers))
        {
            return Err(CoreError::Config(format!(
                "policy.routing rule {:?}: min_score must be <= 100 and reviewers 1 or 2",
                r.name
            )));
        }
        if self.sandbox.cpus <= 0.0 || self.sandbox.memory_mb == 0 || self.sandbox.timeout_secs == 0
        {
            return Err(CoreError::Config(
                "sandbox: cpus, memory_mb and timeout_secs must be positive".to_owned(),
            ));
        }
        for (model, price) in &self.pricing {
            let all = [
                Some(price.input_per_mtok),
                Some(price.output_per_mtok),
                price.cache_read_per_mtok,
                price.cache_write_per_mtok,
            ];
            if all.into_iter().flatten().any(|p| !p.is_finite() || p < 0.0) {
                return Err(CoreError::Config(format!(
                    "pricing.{model}: prices must be finite and non-negative"
                )));
            }
        }
        Ok(())
    }

    /// The provider assigned to `role`, if any.
    pub fn provider_for(&self, role: Role) -> Option<(&str, &ProviderConfig)> {
        self.providers
            .iter()
            .find(|(_, p)| p.roles.contains(&role))
            .map(|(n, p)| (n.as_str(), p))
    }

    /// JSON schema of the whole file, published under docs/.
    pub fn json_schema() -> serde_json::Value {
        serde_json::to_value(schemars::schema_for!(Config)).unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn configured_images_override_defaults_per_language() {
        let c = Config::from_toml("[sandbox.images]\npython = \"my/python:1\"\n").unwrap();
        assert_eq!(c.sandbox.images[&Language::Python], "my/python:1");
        assert_eq!(c.sandbox.images[&Language::Go], "golang:1.24");
    }

    #[test]
    fn egress_image_defaults_to_this_release_and_empty_turns_it_off() {
        let image = format!("ghcr.io/neuroxyz/attestmr:{}", env!("CARGO_PKG_VERSION"));
        assert_eq!(
            Config::default().sandbox.egress_proxy_image.as_deref(),
            Some(image.as_str())
        );
        assert_eq!(
            Config::from_toml("").unwrap().sandbox.egress_proxy_image,
            Some(image)
        );
        let off = Config::from_toml("[sandbox]\negress_proxy_image = \"\"\n").unwrap();
        assert_eq!(off.sandbox.egress_proxy_image, None);
    }

    use super::*;

    #[test]
    fn template_parses_and_validates() {
        let config = Config::from_toml(CONFIG_TEMPLATE).unwrap();
        assert!(config.provider_for(Role::Coder).is_some());
    }

    #[test]
    fn empty_file_gets_defaults() {
        let config = Config::from_toml("").unwrap();
        assert_eq!(config.sandbox.memory_mb, 4096);
        assert_eq!(config.paths.allowed, vec!["**"]);
    }

    #[test]
    fn unknown_keys_are_rejected() {
        let err = Config::from_toml("[sandbox]\nnetwork = true\n").unwrap_err();
        assert!(err.to_string().contains("network"), "{err}");
    }

    #[test]
    fn a_role_cannot_belong_to_two_providers() {
        let text = r#"
            [providers.a]
            kind = "anthropic"
            model = "m1"
            roles = ["coder"]
            [providers.b]
            kind = "openai_compatible"
            model = "m2"
            roles = ["coder"]
        "#;
        let err = Config::from_toml(text).unwrap_err();
        assert!(err.to_string().contains("role coder"), "{err}");
    }

    #[test]
    fn per_step_budgets_are_keyed_by_step() {
        let text = r#"
            [policy.budgets]
            max_usd_per_run = 5.0
            max_usd_per_step = { code = 3.0 }
        "#;
        let config = Config::from_toml(text).unwrap();
        assert_eq!(
            config.policy.budgets.max_usd_per_step.get(&StepKind::Code),
            Some(&Usd::from_dollars(3.0))
        );
    }

    #[test]
    fn routing_is_data() {
        let c = Config::default();
        assert_eq!(c.policy.route(0).unwrap().name, "low");
        assert_eq!(c.policy.route(29).unwrap().reviewers, 1);
        assert_eq!(c.policy.route(30).unwrap().name, "medium");
        let high = c.policy.route(85).unwrap();
        assert!(high.judge && high.mutation_required && high.approvers == ["codeowners"]);
        let custom = Config::from_toml(
            "[[policy.routing]]\nname = \"all\"\nmin_score = 0\nreviewers = 2\njudge = true\n",
        )
        .unwrap();
        assert_eq!(custom.policy.route(99).unwrap().name, "all");
        assert!(
            Config::from_toml("[[policy.routing]]\nname = \"x\"\nmin_score = 10\nreviewers = 1\n")
                .is_err(),
            "no rule for low scores"
        );
    }

    #[test]
    fn negative_prices_are_rejected() {
        let text = "[pricing.m]\ninput_per_mtok = -1.0\noutput_per_mtok = 1.0\n";
        assert!(Config::from_toml(text).is_err());
    }

    /// The published schema must match the code. Regenerate with
    /// `ATTESTMR_UPDATE_SCHEMA=1 cargo test -p attestmr-core`.
    #[test]
    fn published_schema_is_current() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/config.schema.json");
        let generated = serde_json::to_string_pretty(&Config::json_schema()).unwrap() + "\n";
        if std::env::var_os("ATTESTMR_UPDATE_SCHEMA").is_some() {
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, &generated).unwrap();
        }
        let published = std::fs::read_to_string(&path).unwrap_or_default();
        assert!(
            published == generated,
            "docs/config.schema.json is stale; rerun with ATTESTMR_UPDATE_SCHEMA=1"
        );
        let reference =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/src/configuration.md");
        let rendered = crate::config_doc::render(&Config::json_schema());
        if std::env::var_os("ATTESTMR_UPDATE_SCHEMA").is_some() {
            std::fs::create_dir_all(reference.parent().unwrap()).unwrap();
            std::fs::write(&reference, &rendered).unwrap();
        }
        assert!(
            std::fs::read_to_string(&reference).unwrap_or_default() == rendered,
            "docs/src/configuration.md is stale; rerun with ATTESTMR_UPDATE_SCHEMA=1"
        );
    }

    #[test]
    fn subscription_auth_is_claude_code_only_and_never_an_api_key() {
        let base = |agent: &str| {
            format!("[workers]\ndefault = \"a\"\n[workers.agents.a]\nimage = \"i\"\n{agent}")
        };
        let ok =
            Config::from_toml(&base("kind = \"claude_code\"\nauth = \"subscription\"\n")).unwrap();
        assert_eq!(
            ok.workers.agents["a"].credential_env().as_deref(),
            Some("CLAUDE_CODE_OAUTH_TOKEN")
        );
        assert!(Config::from_toml(&base("kind = \"codex\"\nauth = \"subscription\"\n")).is_err());
        assert!(
            Config::from_toml(&base("kind = \"claude_code\"\nauth = \"subscription\"\napi_key_env = \"ANTHROPIC_API_KEY\"\n")).is_err(),
            "an API key would silently take precedence"
        );
        assert!(Config::from_toml(&base(
            "kind = \"claude_code\"\nopencode_config = { provider = {} }\n"
        ))
        .is_err());
    }

    #[test]
    fn companions_run_next_to_the_entry_unless_left_out() {
        let p: Config = Config::from_toml(
            r#"
[project]
entry_component = "gateway"
shared_localhost = true

[[project.components]]
name = "gateway"
path = "gateway"
serve_command = "java -jar gw.jar"
serve_port = 8080

[[project.components]]
name = "pricing"
path = "pricing"
serve_command = "java -jar p.jar"
serve_port = 8081

[[project.components]]
name = "genai"
path = "genai"
serve_command = "java -jar g.jar"
serve_port = 8084
companion = false

[[project.components]]
name = "lib"
path = "lib"
"#,
        )
        .unwrap();
        let view = p.project.service_view();
        assert_eq!(view.serve_port, 8080);
        assert!(view.shared_localhost && view.companions[0].1.shared_localhost);
        let names: Vec<&str> = view.companions.iter().map(|(n, _)| n.as_str()).collect();
        assert_eq!(names, ["pricing"]);
    }

    #[test]
    fn components_run_from_their_folder() {
        let p: Config = Config::from_toml(
            r#"
[project]
env = { SHARED = "1" }

[[project.components]]
name = "orders"
path = "services/orders"
languages = ["java"]
test_commands = ["mvn -B -o test"]
serve_command = "mvn spring-boot:run"
serve_port = 8081
coverage_report = "target/jacoco.json"

[[project.components]]
name = "web"
path = "web/"
languages = ["typescript"]
test_commands = ["npm test"]
"#,
        )
        .unwrap();
        let project = &p.project;
        let touched = project.touched(&["services/orders/src/A.java".into(), "README.md".into()]);
        assert_eq!(touched.len(), 1);
        let (name, orders) = &touched[0];
        assert_eq!(name, "orders");
        assert_eq!(
            orders.test_commands,
            ["cd 'services/orders' && mvn -B -o test"]
        );
        assert_eq!(orders.serve_port, 8081);
        assert_eq!(
            orders.coverage_report.as_deref(),
            Some("services/orders/target/jacoco.json")
        );
        assert_eq!(orders.env["SHARED"], "1");
        assert_eq!(orders.languages, [Language::Java]);
        assert_eq!(
            project
                .touched(&["web/src/a.ts".into(), "services/orders/x".into()])
                .len(),
            2
        );
        assert!(
            project.touched(&["docs/x.md".into()]).is_empty(),
            "nothing to check"
        );
        assert_eq!(
            project.for_file("web/src/app.test.ts").test_commands,
            ["cd 'web' && npm test"]
        );
    }
}
