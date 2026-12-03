//! Running sealed tests against the coder's branch, and the only feedback the
//! coder ever gets about them.

use std::collections::BTreeMap;
use std::path::Path;

use attestmr_core::config::{ProjectConfig, SandboxConfig};
use attestmr_sandbox::Sandbox;
use serde::{Deserialize, Serialize};

use super::author::HiddenError;
use super::model::{criterion_text, HiddenSuite};
use super::workspace::{
    has_cli, has_http, outcomes, run_tests, write_tests, Outcome, RunPlan, HIDDEN_DIR,
};
use crate::spec::Spec;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CriterionResult {
    pub requirement: String,
    pub criterion: usize,
    pub text: String,
    /// All of the criterion's tests passed. False when it has no tests.
    pub passed: bool,
    pub tests: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HiddenRun {
    /// Per-test outcomes. Contains failure messages, so never shown to the coder.
    pub results: BTreeMap<String, Outcome>,
    pub criteria: Vec<CriterionResult>,
    /// Set when the run itself broke (install failed, no report), not the tests.
    pub infrastructure_error: Option<String>,
}

impl HiddenRun {
    pub fn all_passed(&self) -> bool {
        self.infrastructure_error.is_none()
            && self
                .criteria
                .iter()
                .filter(|c| c.tests > 0)
                .all(|c| c.passed)
    }
}

/// Clones `branch` of `repo` into a fresh directory, adds the decrypted tests,
/// runs them in a new sandbox and deletes the copy.
pub async fn run_against_branch(
    suite: &HiddenSuite,
    spec: &Spec,
    repo: &Path,
    branch: &str,
    project: &ProjectConfig,
    sandbox: &dyn Sandbox,
    sandbox_config: &SandboxConfig,
) -> Result<HiddenRun, HiddenError> {
    let tmp = tempfile::tempdir()?;
    let work = tmp.path().join("work");
    clone_branch(repo, branch, &work).await?;
    if suite.language == super::model::TestLanguage::Native {
        return run_native(suite, spec, &work, project, sandbox, sandbox_config).await;
    }
    let tests: Vec<_> = suite.tests.iter().collect();
    write_tests(&work, suite.language, &tests)?;
    if let Some(plan) = black_box_plan(suite, spec, project, sandbox, sandbox_config, &work).await?
    {
        let result = run_tests(sandbox, sandbox_config, suite.language, &work, &plan).await;
        let _ = std::fs::remove_dir_all(work.join(HIDDEN_DIR));
        let (out, junit) = result?;
        return Ok(summarize(suite, spec, &tests, &out, junit));
    }
    let plan = RunPlan {
        service: None,
        cli_bridge: false,
        dependencies: attestmr_sandbox::services::resolve(project, None)
            .map_err(HiddenError::Config)?,
        env: project.env.clone(),
        shared_localhost: project.shared_localhost,
        install_commands: project.install_commands.clone(),
        serve_command: has_http(&spec.contract)
            .then(|| project.serve_command.clone())
            .flatten(),
        serve_port: project.serve_port,
        cli_command: has_cli(&spec.contract)
            .then(|| project.cli_command.clone())
            .flatten(),
    };
    let result = run_tests(sandbox, sandbox_config, suite.language, &work, &plan).await;
    // Remove the copy explicitly before anything else can look at the checkout.
    let _ = std::fs::remove_dir_all(work.join(HIDDEN_DIR));
    let (out, junit) = result?;
    Ok(summarize(suite, spec, &tests, &out, junit))
}

/// A clean clone of `branch` of `repo` at `work`, without running hooks.
pub(crate) async fn clone_branch(
    repo: &Path,
    branch: &str,
    work: &Path,
) -> Result<(), HiddenError> {
    let clone = tokio::process::Command::new("git")
        .args([
            "-c",
            "core.hooksPath=/dev/null",
            "clone",
            "--quiet",
            "--no-hardlinks",
            "--single-branch",
            "--branch",
        ])
        .arg(branch)
        .arg("--")
        .arg(repo)
        .arg(work)
        .output()
        .await?;
    if !clone.status.success() {
        return Err(HiddenError::Config(format!(
            "cannot check out {branch}: {}",
            String::from_utf8_lossy(&clone.stderr).trim()
        )));
    }
    Ok(())
}

/// What the coder may learn: which requirement and criterion fail. Never the
/// test code, its inputs, assertions or output, so the coder can't overfit.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Feedback {
    pub requirement: String,
    pub criterion: String,
    pub status: String,
}

pub fn coder_feedback(run: &HiddenRun) -> Vec<Feedback> {
    run.criteria
        .iter()
        .filter(|c| c.tests > 0 && !c.passed)
        .map(|c| Feedback {
            requirement: c.requirement.clone(),
            criterion: c.text.clone(),
            status: "failing".to_owned(),
        })
        .collect()
}

pub fn render_feedback(items: &[Feedback]) -> String {
    let mut s = String::from("Acceptance criteria that are not met yet:\n");
    for f in items {
        s.push_str(&format!(
            "- {}: {} — {}\n",
            f.requirement, f.criterion, f.status
        ));
    }
    s
}

fn summarize(
    suite: &HiddenSuite,
    spec: &Spec,
    tests: &[&crate::hidden::HiddenTest],
    out: &attestmr_sandbox::Output,
    junit: Option<String>,
) -> HiddenRun {
    let results = outcomes(junit.as_deref(), tests, suite.language);
    let infrastructure_error = junit.is_none().then(|| {
        format!(
            "no test report (exit {:?}{}): {}",
            out.exit_code,
            if out.timed_out { ", timed out" } else { "" },
            out.stderr
                .lines()
                .rev()
                .take(20)
                .collect::<Vec<_>>()
                .into_iter()
                .rev()
                .collect::<Vec<_>>()
                .join("\n")
        )
    });
    HiddenRun {
        criteria: criteria(suite, spec, &results),
        results,
        infrastructure_error,
    }
}

fn criteria(
    suite: &HiddenSuite,
    spec: &Spec,
    results: &BTreeMap<String, Outcome>,
) -> Vec<CriterionResult> {
    let mut criteria = Vec::new();
    for r in &spec.requirements {
        for (i, c) in r.acceptance_criteria.iter().enumerate() {
            let keys: Vec<&str> = suite
                .tests
                .iter()
                .filter(|t| t.requirement == r.id && t.criterion == i + 1)
                .map(|t| t.key.as_str())
                .collect();
            let passed = !keys.is_empty()
                && keys
                    .iter()
                    .all(|k| results.get(*k) == Some(&Outcome::Passed));
            criteria.push(CriterionResult {
                requirement: r.id.clone(),
                criterion: i + 1,
                text: criterion_text(c),
                passed,
                tests: keys.len(),
            });
        }
    }
    criteria
}

/// Runs a `Native` suite: each test file on its own, through the project's
/// own framework, in a prepared copy of the checkout at `work`.
async fn run_native(
    suite: &HiddenSuite,
    spec: &Spec,
    work: &Path,
    project: &ProjectConfig,
    sandbox: &dyn Sandbox,
    sandbox_config: &SandboxConfig,
) -> Result<HiddenRun, HiddenError> {
    use crate::native::{NativeProofs, Revision, RunOutcome};
    let language = suite
        .native_language
        .or_else(|| project.languages.first().copied())
        .ok_or_else(|| HiddenError::Config("the suite does not name its language".into()))?;
    let runner = NativeProofs::new(project, sandbox_config, language, "")?;
    let mut results = BTreeMap::new();
    let mut infrastructure_error = None;
    for t in &suite.tests {
        let Some(path) = t.path.as_deref() else {
            results.insert(
                t.key.clone(),
                Outcome::Error {
                    message: "the test has no path".into(),
                },
            );
            continue;
        };
        let outcome = match runner
            .run_test(work, Revision::Head, path, &t.code, sandbox, sandbox_config)
            .await
        {
            RunOutcome::NotReproduced => Outcome::Passed,
            RunOutcome::Reproduced => Outcome::Failed {
                message: "the test failed".into(),
            },
            // The tests compile against the contract; code that does not
            // provide it, or does not build, fails the criterion.
            RunOutcome::SyntaxError(m) => Outcome::Failed {
                message: format!("does not compile against the branch: {m}"),
            },
            RunOutcome::Timeout => Outcome::Failed {
                message: "timed out".into(),
            },
            RunOutcome::Other(m) if m.starts_with("the build failed") => {
                Outcome::Failed { message: m }
            }
            RunOutcome::Other(m) if m.starts_with("installing dependencies failed") => {
                infrastructure_error = Some(m.clone());
                Outcome::Error { message: m }
            }
            other => Outcome::Error {
                message: other.invalid().unwrap_or_default(),
            },
        };
        results.insert(t.key.clone(), outcome);
    }
    Ok(HiddenRun {
        criteria: criteria(suite, spec, &results),
        results,
        infrastructure_error,
    })
}

/// For a service in a language without function-level hidden tests: install
/// and build the project in its own image, then serve it as `app` next to the
/// Python test container. `None` when this run is not black-box.
async fn black_box_plan(
    suite: &HiddenSuite,
    spec: &Spec,
    project: &ProjectConfig,
    sandbox: &dyn Sandbox,
    config: &SandboxConfig,
    work: &Path,
) -> Result<Option<RunPlan>, HiddenError> {
    use attestmr_core::languages::{has_function_tests, sandbox_env};
    use attestmr_sandbox::{Limits, Network, SandboxSpec, ServiceSpec};
    let Some(lang) = project.languages.first().copied() else {
        return Ok(None);
    };
    // HTTP endpoints need the server; CLI commands need the command and the bridge.
    let http = has_http(&spec.contract) && project.serve_command.is_some();
    let cli = has_cli(&spec.contract) && project.cli_command.is_some();
    if has_function_tests(lang)
        || suite.language != crate::hidden::TestLanguage::Python
        || !(http || cli)
    {
        return Ok(None);
    }
    let image = config
        .images
        .get(&lang)
        .cloned()
        .ok_or_else(|| HiddenError::Config(format!("no sandbox image for {lang:?}")))?;
    let mut env = sandbox_env(&project.languages);
    env.extend(project.env.clone());
    let step = |cmd: &str, network: Network| SandboxSpec {
        image: image.clone(),
        command: vec!["sh".into(), "-c".into(), cmd.to_owned()],
        workdir: work.to_path_buf(),
        env: env.clone(),
        network,
        limits: Limits::from_config(config),
        output_limit: config.output_limit_bytes,
        mounts: Vec::new(),
        docker: None,
    };
    let cmds = project
        .install_commands
        .iter()
        .map(|c| (c, Network::Registries(config.registries.clone())))
        .chain(project.build_commands.iter().map(|c| (c, Network::Off)));
    for (cmd, network) in cmds {
        let out = sandbox.run(&step(cmd, network)).await?;
        if !out.success() {
            return Err(HiddenError::Config(format!(
                "preparing the service failed at `{cmd}`: {}",
                failure_tail(&out)
            )));
        }
    }
    // The other services of the system run next to the one under test,
    // known by their component names, each built in its own image.
    let mut companions = Vec::new();
    for (name, c) in &project.companions {
        let (Some(serve), Some(lang)) = (c.serve_command.clone(), c.languages.first().copied())
        else {
            continue;
        };
        let image = config.images.get(&lang).cloned().ok_or_else(|| {
            HiddenError::Config(format!("no sandbox image for {lang:?} ({name})"))
        })?;
        let mut env = sandbox_env(&c.languages);
        env.extend(c.env.clone());
        let prepare = c
            .install_commands
            .iter()
            .map(|cmd| (cmd, Network::Registries(config.registries.clone())))
            .chain(c.build_commands.iter().map(|cmd| (cmd, Network::Off)));
        for (cmd, network) in prepare {
            let out = sandbox
                .run(&SandboxSpec {
                    image: image.clone(),
                    env: env.clone(),
                    ..step(cmd, network)
                })
                .await?;
            if !out.success() {
                return Err(HiddenError::Config(format!(
                    "preparing {name} failed at `{cmd}`: {}",
                    failure_tail(&out)
                )));
            }
        }
        let port = c.serve_port;
        companions.push(ServiceSpec {
            image,
            command: vec!["sh".into(), "-c".into(), serve],
            env,
            alias: name.clone(),
            user: None,
            kind: Default::default(),
            ready: Some(format!(
                "(command -v bash >/dev/null && bash -c 'echo > /dev/tcp/127.0.0.1/{port}') 2>/dev/null || nc -z 127.0.0.1 {port}"
            )),
        });
    }
    let serve = project.serve_command.clone().filter(|_| http);
    let command = match (cli, project.cli_command.as_deref()) {
        (true, Some(c)) => {
            crate::hidden::bridge::write_scripts(work)?;
            crate::hidden::bridge::service_command(serve.as_deref(), c)
        }
        _ => serve.clone().unwrap_or_default(),
    };
    Ok(Some(RunPlan {
        install_commands: Vec::new(),
        serve_command: serve,
        serve_port: project.serve_port,
        cli_command: None,
        cli_bridge: cli,
        dependencies: attestmr_sandbox::services::resolve(project, None)
            .map_err(HiddenError::Config)?
            .into_iter()
            .chain(companions)
            .collect(),
        env: project.env.clone(),
        shared_localhost: project.shared_localhost,
        service: Some(ServiceSpec {
            image,
            command: vec!["sh".into(), "-c".into(), command],
            env,
            alias: "app".into(),
            user: None,
            kind: Default::default(),
            ready: None,
        }),
    }))
}

/// The last lines of both streams: quiet build tools (`mvn -q`) print
/// their errors on stdout.
fn failure_tail(out: &attestmr_sandbox::Output) -> String {
    let lines: Vec<&str> = out
        .stdout
        .lines()
        .chain(out.stderr.lines())
        .filter(|l| !l.trim().is_empty() && !l.starts_with("Picked up JAVA_TOOL_OPTIONS"))
        .collect();
    lines[lines.len().saturating_sub(15)..].join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn feedback_names_criteria_only() {
        let run = HiddenRun {
            results: BTreeMap::from([(
                "test_req001_c1_x".to_owned(),
                Outcome::Failed {
                    message: "assert submit_request(7, '2026-01-01') == 'pending-4471'".into(),
                },
            )]),
            criteria: vec![
                CriterionResult {
                    requirement: "REQ-001".into(),
                    criterion: 1,
                    text: "Given an employee, when they submit, then a pending request exists"
                        .into(),
                    passed: false,
                    tests: 1,
                },
                CriterionResult {
                    requirement: "REQ-002".into(),
                    criterion: 1,
                    text: "untested".into(),
                    passed: false,
                    tests: 0,
                },
            ],
            infrastructure_error: None,
        };
        let text = render_feedback(&coder_feedback(&run));
        assert!(text.contains(
            "REQ-001: Given an employee, when they submit, then a pending request exists — failing"
        ));
        for leak in [
            "pending-4471",
            "assert",
            "submit_request(",
            "test_req001",
            "2026-01-01",
        ] {
            assert!(!text.contains(leak), "feedback leaks {leak:?}: {text}");
        }
        assert!(
            !text.contains("REQ-002"),
            "criteria without tests are not reported as failing"
        );
    }
}
