//! The `hidden_tests` pipeline step: author, validate and seal before coding.

use std::path::PathBuf;
use std::sync::Arc;

use async_trait::async_trait;
use attestmr_core::config::{Config, ProviderConfig};
use attestmr_core::{Redactor, Role, StepContext, StepError, StepHandler, StepKind, StepOutcome};
use attestmr_llm::{MeteredProvider, Providers};
use attestmr_sandbox::Sandbox;

use super::author::{author_suite, AuthorContext};
use super::conventions;
use super::model::HiddenSuite;
use super::seal::{read_manifest, seal};
use crate::spec::SpecDir;

pub struct HiddenServices {
    pub config: Config,
    pub data_dir: PathBuf,
    pub providers: Providers,
    pub sandbox: Arc<dyn Sandbox>,
    /// The seal key is registered here so it can never reach logs or events.
    pub redactor: Redactor,
    /// Command-line override of `policy.hidden_tests.allow_same_model`.
    pub allow_same_model: bool,
}

fn same_model(a: &ProviderConfig, b: &ProviderConfig) -> bool {
    a.kind.vendor() == b.kind.vendor()
        && attestmr_core::models::same_model(&a.model, &b.model)
        && a.base_url == b.base_url
}

/// The test author must not be the coder's model: a model shares its own
/// blind spots, so its tests would miss the same mistakes its code makes.
pub fn check_model_independence(config: &Config, allow_same: bool) -> Result<(), String> {
    let author = config
        .provider_for(Role::TestAuthor)
        .ok_or("no provider has the test_author role")?;
    // The coding agent's model counts too: it is the code the tests examine.
    if let Some(agent) = config
        .workers
        .default
        .as_ref()
        .and_then(|n| config.workers.agents.get(n))
    {
        let same = match agent.model.as_deref() {
            Some(m) => attestmr_core::models::same_model(m, &author.1.model),
            // With no model set the agent uses its CLI's default, which may
            // be the author's model; the family is all that is known.
            None => attestmr_core::models::default_agent_family(agent.kind)
                .is_some_and(|f| f == attestmr_core::models::model_family(&author.1.model)),
        };
        if same && !allow_same {
            return Err(format!(
                "test_author ({}: {}) is the same model as the coding agent{}; configure a different model, \
                 or pass --allow-same-model / set policy.hidden_tests.allow_same_model",
                author.0,
                author.1.model,
                if agent.model.is_none() {
                    " (or may be: set the agent's model)"
                } else {
                    ""
                }
            ));
        }
    }
    if let Some(coder) = config.provider_for(Role::Coder) {
        if same_model(coder.1, author.1) && !allow_same {
            return Err(format!(
                "test_author ({}: {}) is the same model as coder; configure a different provider or model, \
                 or pass --allow-same-model / set policy.hidden_tests.allow_same_model",
                author.0, author.1.model
            ));
        }
    }
    Ok(())
}

pub struct HiddenTestsStep(pub Arc<HiddenServices>);

fn failed(e: impl std::fmt::Display) -> StepError {
    StepError::Failed(e.to_string())
}

#[async_trait]
impl StepHandler for HiddenTestsStep {
    async fn run(&self, ctx: &StepContext) -> Result<StepOutcome, StepError> {
        let s = &self.0;
        if !s.config.policy.hidden_tests.enabled {
            return Ok(StepOutcome::Skipped {
                reason: "hidden tests are disabled in [policy.hidden_tests]".into(),
            });
        }
        let run_id = ctx.run.id.to_string();
        let (spec, _) = SpecDir::new(&s.data_dir, &run_id)
            .read_frozen()
            .map_err(failed)?;
        let spec_hash = spec.hash();

        // Sealed already for this exact spec: a resume after a crash.
        if let Some(m) = read_manifest(&s.data_dir, &run_id).map_err(failed)? {
            if m.spec_hash == spec_hash {
                return Ok(StepOutcome::Completed(
                    serde_json::json!({ "tests": m.tests.len(), "unverified": m.unverified, "resumed": true }),
                ));
            }
        }

        let policy = &s.config.policy.hidden_tests;
        check_model_independence(&s.config, policy.allow_same_model || s.allow_same_model)
            .map_err(StepError::Failed)?;
        // Checked before spending money on authoring.
        let secret = std::env::var(&policy.seal_key_env)
            .ok()
            .filter(|k| !k.trim().is_empty())
            .ok_or_else(|| {
                StepError::Failed(format!(
                    "{} is not set; create a key with `attestmr seal keygen`",
                    policy.seal_key_env
                ))
            })?;
        s.redactor.register(secret.clone());

        let repo = PathBuf::from(&ctx.run.repo);
        let project = s.config.project.service_view();
        let languages = project.languages.clone();
        let detected = tokio::task::spawn_blocking(move || conventions::detect(&repo, &languages))
            .await
            .map_err(failed)?;
        // Services in other languages get black-box tests in Python against
        // their HTTP endpoints, run with the service in its own container.
        let black_box = detected.is_none()
            && ((super::workspace::has_http(&spec.contract) && project.serve_command.is_some())
                || (super::workspace::has_cli(&spec.contract) && project.cli_command.is_some()));
        // Other languages get tests in their own framework when the contract
        // has functions to call, or when there is no endpoint to test from
        // outside; an HTTP or CLI contract alone keeps the black-box tests.
        let native_language = project.languages.first().copied().filter(|l| {
            *l != attestmr_core::config::Language::Cpp && crate::native::guidance(*l).is_some()
        });
        let has_functions = spec
            .contract
            .items
            .iter()
            .any(|i| matches!(i, crate::contract::ContractItem::Function { .. }));
        let native =
            detected.is_none() && native_language.is_some() && (has_functions || !black_box);
        let black_box = black_box && !native;
        let detected = detected.or_else(|| {
            native.then(|| conventions::TestConventions {
                language: super::model::TestLanguage::Native,
                repo_framework: native_language
                    .and_then(crate::native::guidance)
                    .map(|g| g.replace("A FailingTest is", "Each test is")),
                fixture_names: Vec::new(),
            })
        });
        let Some(conv) = detected.or_else(|| {
            black_box.then(|| conventions::TestConventions {
                language: super::model::TestLanguage::Python,
                repo_framework: None,
                fixture_names: Vec::new(),
            })
        }) else {
            return Ok(StepOutcome::Skipped {
                reason: "no supported test language, and no HTTP endpoints with a serve_command for black-box tests".into(),
            });
        };
        let spec = if black_box {
            let mut s = spec.clone();
            s.contract.items.retain(|i| {
                matches!(
                    i,
                    crate::contract::ContractItem::HttpEndpoint { .. }
                        | crate::contract::ContractItem::CliCommand { .. }
                )
            });
            s
        } else {
            spec
        };

        let author = s.providers.for_role(Role::TestAuthor)?;
        let metered = MeteredProvider::new(
            author.as_ref(),
            s.providers.pricing(author.model()),
            ctx.ledger.clone(),
            StepKind::HiddenTests,
        );
        // The judge should differ from the author, or it grades its own work.
        let judge = if policy.judge_tests {
            s.providers
                .for_role(Role::Judge)
                .ok()
                .filter(|j| j.model() != author.model())
        } else {
            None
        };
        let judge_metered = judge.as_ref().map(|j| {
            MeteredProvider::new(
                j.as_ref(),
                s.providers.pricing(j.model()),
                ctx.ledger.clone(),
                StepKind::HiddenTests,
            )
        });
        // A follow-up run for an edited spec keeps the parent's tests for
        // requirements that did not change; only the rest are written anew.
        let (to_author, mut tests, mut unverified, reused) =
            inherit_from_parent(&s.data_dir, &run_id, &spec, &secret, conv.language);
        // Native tests are validated on a prepared checkout of the base branch.
        let base_dir = tempfile::tempdir().map_err(failed)?;
        let native_runner = match (native, native_language) {
            (true, Some(l)) => {
                let base = base_dir.path().join("base");
                super::runner::clone_branch(
                    std::path::Path::new(&ctx.run.repo),
                    &ctx.run.base_ref,
                    &base,
                )
                .await
                .map_err(failed)?;
                Some((
                    crate::native::NativeProofs::new(&project, &s.config.sandbox, l, "")
                        .map_err(failed)?,
                    base,
                ))
            }
            _ => None,
        };
        let authored = if to_author.requirements.is_empty() {
            crate::hidden::author::Authored {
                tests: Vec::new(),
                dropped: Vec::new(),
                unverified: Vec::new(),
            }
        } else {
            author_suite(
                &to_author,
                &AuthorContext {
                    provider: &metered,
                    judge: judge_metered
                        .as_ref()
                        .map(|j| j as &dyn attestmr_llm::LlmProvider),
                    sandbox: s.sandbox.as_ref(),
                    sandbox_config: &s.config.sandbox,
                    conventions: &conv,
                    native: native_runner.as_ref().map(|(runner, base)| {
                        crate::hidden::author::NativeAuthoring { runner, base }
                    }),
                },
            )
            .await
            .map_err(failed)?
        };
        tests.extend(authored.tests);
        unverified.extend(authored.unverified);

        let suite = HiddenSuite {
            run_id: run_id.clone(),
            spec_hash,
            language: conv.language,
            native_language: native.then_some(native_language).flatten(),
            author_model: author.model().to_owned(),
            tests,
            unverified,
            dropped: authored.dropped,
        };
        let manifest = seal(&s.data_dir, &suite, &secret).map_err(failed)?;
        let payload = serde_json::to_value(&manifest).map_err(failed)?;
        ctx.store
            .append_event(
                ctx.run.id,
                Some(StepKind::HiddenTests),
                "hidden_tests.sealed",
                &payload,
            )
            .await?;

        // Step output is read by reports; keep failure detail to one short line
        // so no test code or traceback ends up there.
        let dropped: Vec<_> = suite
            .dropped
            .iter()
            .map(|d| serde_json::json!({ "requirement": d.requirement, "criterion": d.criterion, "reason": d.reason.lines().next().unwrap_or("").chars().take(120).collect::<String>() }))
            .collect();
        Ok(StepOutcome::Completed(serde_json::json!({
            "tests": suite.tests.len(),
            "unverified": suite.unverified,
            "dropped": dropped,
            "language": suite.language,
            "reused_from_parent": reused,
            "black_box": black_box,
        })))
    }
}

/// Tests and unverified criteria carried over from the parent run's sealed
/// suite for requirements whose text and criteria are unchanged, plus the
/// part of the spec that still needs tests. Without a usable parent, the
/// whole spec is authored.
fn inherit_from_parent(
    data_dir: &std::path::Path,
    run_id: &str,
    spec: &crate::Spec,
    secret: &str,
    language: crate::hidden::TestLanguage,
) -> (
    crate::Spec,
    Vec<crate::hidden::HiddenTest>,
    Vec<crate::hidden::model::CriterionRef>,
    Vec<String>,
) {
    let whole = (spec.clone(), Vec::new(), Vec::new(), Vec::new());
    let Some(parent) = SpecDir::new(data_dir, run_id).parent() else {
        return whole;
    };
    let (Ok((parent_spec, _)), Ok(Some(parent_suite))) = (
        SpecDir::new(data_dir, &parent).read_frozen(),
        crate::hidden::read_suite(data_dir, &parent, Some(secret)),
    ) else {
        return whole;
    };
    if parent_suite.language != language {
        return whole;
    }
    let reused = crate::diff::diff(&parent_spec, spec).unchanged;
    let tests = parent_suite
        .tests
        .into_iter()
        .filter(|t| reused.contains(&t.requirement))
        .collect();
    let unverified = parent_suite
        .unverified
        .into_iter()
        .filter(|u| reused.contains(&u.requirement))
        .collect();
    let mut rest = spec.clone();
    rest.requirements.retain(|r| !reused.contains(&r.id));
    (rest, tests, unverified, reused)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config(coder_model: &str, author_model: &str) -> Config {
        Config::from_toml(&format!(
            r#"
            [providers.a]
            kind = "anthropic"
            model = "{coder_model}"
            roles = ["coder"]
            [providers.b]
            kind = "anthropic"
            model = "{author_model}"
            roles = ["test_author"]
            "#
        ))
        .unwrap()
    }

    #[test]
    fn same_model_is_refused_unless_allowed() {
        assert!(check_model_independence(&config("m1", "m2"), false).is_ok());
        let err = check_model_independence(&config("m1", "m1"), false).unwrap_err();
        assert!(err.contains("same model"), "{err}");
        assert!(check_model_independence(&config("m1", "m1"), true).is_ok());
    }

    #[test]
    fn the_coding_agent_model_counts_too() {
        let mut c = config("m1", "m2");
        c.workers.agents.insert(
            "claude".into(),
            attestmr_core::config::AgentConfig {
                kind: attestmr_core::config::AgentKind::ClaudeCode,
                image: "i".into(),
                model: Some("m2".into()),
                api_key_env: None,
                endpoints: vec![],
                timeout_secs: 60,
                max_turns: None,
                max_budget_usd: None,
                command: vec![],
                codex_sandbox: None,
                auth: Default::default(),
                opencode_config: None,
            },
        );
        c.workers.default = Some("claude".into());
        assert!(check_model_independence(&c, false)
            .unwrap_err()
            .contains("coding agent"));
        // Another name for the same model, and an agent on its default model.
        c.workers.agents.get_mut("claude").unwrap().model = Some("sonnet".into());
        let mut named = c.clone();
        named.providers.get_mut("b").unwrap().model = "claude-sonnet-5-5".into();
        assert!(check_model_independence(&named, false).is_err());
        named.workers.agents.get_mut("claude").unwrap().model = None;
        assert!(check_model_independence(&named, false)
            .unwrap_err()
            .contains("set the agent's model"));
        named.providers.get_mut("b").unwrap().model = "qwen3-coder".into();
        assert!(check_model_independence(&named, false).is_ok());
    }

    #[test]
    fn an_alias_of_the_coder_model_is_the_same_model() {
        assert!(check_model_independence(&config("claude-opus-5-5", "opus"), false).is_err());
        assert!(check_model_independence(&config("claude-opus-5-5", "sonnet"), false).is_ok());
    }
}
