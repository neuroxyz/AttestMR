//! Builds providers from `[providers]` and hands them out by role.

use std::collections::BTreeMap;
use std::sync::Arc;

use attestmr_core::config::{Config, ModelPricing, ProviderKind};
use attestmr_core::{Redactor, Role};

use crate::anthropic::AnthropicProvider;
use crate::claude_code::ClaudeCodeProvider;
use crate::error::LlmError;
use crate::openai::OpenAiCompatibleProvider;
use crate::provider::LlmProvider;

#[derive(Clone, Default)]
pub struct Providers {
    by_role: BTreeMap<Role, Arc<dyn LlmProvider>>,
    pricing: BTreeMap<String, ModelPricing>,
}

impl Providers {
    /// Reads API keys from the environment and registers each with the redactor,
    /// so a key echoed back in an error message never reaches logs or events.
    pub fn from_config(config: &Config, redactor: &Redactor) -> Result<Self, LlmError> {
        Self::from_config_with_env(config, redactor, |name| std::env::var(name).ok())
    }

    pub fn from_config_with_env(
        config: &Config,
        redactor: &Redactor,
        env: impl Fn(&str) -> Option<String>,
    ) -> Result<Self, LlmError> {
        let mut by_role = BTreeMap::new();
        for (name, pc) in &config.providers {
            if pc.roles.is_empty() {
                continue;
            }
            let key = match &pc.effective_api_key_env() {
                Some(var) => {
                    let key = env(var)
                        .filter(|k| !k.is_empty())
                        .ok_or_else(|| LlmError::MissingApiKey(var.clone()))?;
                    redactor.register(key.clone());
                    Some(key)
                }
                None => None,
            };
            let provider: Arc<dyn LlmProvider> = match pc.kind {
                ProviderKind::Anthropic => {
                    let key = key.ok_or_else(|| {
                        LlmError::MissingApiKey(format!("[providers.{name}] api_key_env"))
                    })?;
                    Arc::new(AnthropicProvider::from_config(name, pc, key)?)
                }
                ProviderKind::OpenaiCompatible => {
                    Arc::new(OpenAiCompatibleProvider::from_config(name, pc, key)?)
                }
                ProviderKind::ClaudeCode => {
                    let key = key.ok_or_else(|| {
                        LlmError::MissingApiKey(format!("[providers.{name}] api_key_env"))
                    })?;
                    Arc::new(ClaudeCodeProvider::from_config(
                        name,
                        pc,
                        key,
                        &config.sandbox,
                        redactor,
                    ))
                }
            };
            for role in &pc.roles {
                by_role.insert(*role, provider.clone());
            }
        }
        Ok(Self {
            by_role,
            pricing: config.pricing.clone(),
        })
    }

    /// For tests and embedding: explicit providers per role.
    pub fn from_parts(
        by_role: BTreeMap<Role, Arc<dyn LlmProvider>>,
        pricing: BTreeMap<String, ModelPricing>,
    ) -> Self {
        Self { by_role, pricing }
    }

    pub fn for_role(&self, role: Role) -> Result<Arc<dyn LlmProvider>, LlmError> {
        self.by_role
            .get(&role)
            .cloned()
            .ok_or(LlmError::NoProviderForRole(role))
    }

    pub fn pricing(&self, model: &str) -> Option<ModelPricing> {
        self.pricing.get(model).cloned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CONFIG: &str = r#"
        [providers.a]
        kind = "anthropic"
        model = "model-a"
        roles = ["coder"]
        api_key_env = "KEY_A"
        [providers.local]
        kind = "openai_compatible"
        model = "model-b"
        base_url = "http://localhost:11434/v1"
        roles = ["reviewer_b"]
    "#;

    #[test]
    fn keys_come_from_env_and_are_registered_for_redaction() {
        let config = Config::from_toml(CONFIG).unwrap();
        let redactor = Redactor::new();
        let providers = Providers::from_config_with_env(&config, &redactor, |v| {
            (v == "KEY_A").then(|| "key-aaaaaaaaaaaa".into())
        })
        .unwrap();
        assert_eq!(providers.for_role(Role::Coder).unwrap().model(), "model-a");
        assert_eq!(
            providers.for_role(Role::ReviewerB).unwrap().model(),
            "model-b"
        );
        assert!(providers.for_role(Role::Triage).is_err());
        assert_eq!(
            redactor.redact_str("x key-aaaaaaaaaaaa y"),
            "x [REDACTED] y"
        );
    }

    #[test]
    fn missing_key_is_an_error_naming_the_variable() {
        let config = Config::from_toml(CONFIG).unwrap();
        let err = Providers::from_config_with_env(&config, &Redactor::new(), |_| None)
            .err()
            .unwrap();
        assert!(err.to_string().contains("KEY_A"), "{err}");
    }

    #[test]
    fn a_claude_code_provider_reads_the_token_its_auth_needs() {
        // The example from docs/src/workers.md.
        let config = Config::from_toml(
            r#"
            [providers.claude]
            kind = "claude_code"
            model = "sonnet"
            roles = ["reviewer_a", "judge", "triage", "summary"]
            claude_code = { auth = "subscription" }

            [providers.local]
            preset = "ollama"
            kind = "openai_compatible"
            model = "qwen3-coder:32b"
            roles = ["reviewer_b", "test_author"]
            "#,
        )
        .unwrap();
        config.validate().unwrap();
        let redactor = Redactor::new();
        let providers = Providers::from_config_with_env(&config, &redactor, |v| {
            (v == "CLAUDE_CODE_OAUTH_TOKEN").then(|| "oauth-token-aaaaaaaa".into())
        })
        .unwrap();
        let judge = providers.for_role(Role::Judge).unwrap();
        assert_eq!((judge.name(), judge.model()), ("claude", "sonnet"));
        assert!(judge.native_structured_output());
        assert_eq!(redactor.redact_str("oauth-token-aaaaaaaa"), "[REDACTED]");

        let mut key = config.clone();
        key.providers.get_mut("claude").unwrap().claude_code = None;
        let missing = Providers::from_config_with_env(&key, &redactor, |_| None)
            .err()
            .unwrap();
        assert!(
            missing.to_string().contains("ANTHROPIC_API_KEY"),
            "{missing}"
        );
    }
}
