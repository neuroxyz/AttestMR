//! Runs the repository's own build, test and lint commands on a fresh checkout
//! of the work branch, plus tests with coverage.

use std::collections::BTreeMap;
use std::path::Path;

use attestmr_core::config::{CoverageFormat, Language, ProjectConfig, SandboxConfig};
use attestmr_core::Redactor;
use attestmr_sandbox::{Limits, Network, Sandbox, SandboxSpec};
use serde::{Deserialize, Serialize};

use crate::coverage::{parse, CoverageMap};
use crate::QualityError;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CommandKind {
    Install,
    Build,
    Test,
    Lint,
    Coverage,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommandResult {
    pub kind: CommandKind,
    pub command: String,
    pub exit: Option<i32>,
    pub timed_out: bool,
    pub passed: bool,
    /// Last lines of output, redacted.
    pub tail: String,
    /// Failed, then passed on a rerun with nothing changed: a flaky test,
    /// which is reported but does not block.
    #[serde(default)]
    pub flaky: bool,
    /// Tests that failed in some runs and passed in others.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub flaky_tests: Vec<String>,
    /// Tests that failed in every run, by name, when the runner's output
    /// names them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub failed_tests: Vec<String>,
}

/// Reruns of a failing test command before it counts as a real failure.
pub const FLAKY_RERUNS: usize = 2;

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct VisibleRun {
    pub commands: Vec<CommandResult>,
    pub coverage: Option<CoverageMap>,
    pub coverage_error: Option<String>,
}

impl VisibleRun {
    /// Adds a component's run. Coverage paths a tool reported relative to
    /// the component's folder become repository-relative.
    pub fn merge(&mut self, other: VisibleRun, folder: Option<&str>) {
        self.commands.extend(other.commands);
        if let Some(map) = other.coverage {
            let into = self.coverage.get_or_insert_with(Default::default);
            for (file, cov) in map {
                let file = match folder {
                    Some(f) if !file.starts_with(&format!("{f}/")) => format!("{f}/{file}"),
                    _ => file,
                };
                into.insert(file, cov);
            }
        }
        if let Some(e) = other.coverage_error {
            self.coverage_error = Some(match self.coverage_error.take() {
                Some(prev) => format!("{prev}; {e}"),
                None => e,
            });
        }
    }

    /// Every build, test and lint command passed.
    pub fn passed(&self) -> bool {
        self.commands
            .iter()
            .filter(|c| c.kind != CommandKind::Coverage)
            .all(|c| c.passed)
    }

    pub fn tests_passed(&self) -> bool {
        self.commands
            .iter()
            .filter(|c| c.kind == CommandKind::Test)
            .all(|c| c.passed)
    }
}

const REPORT: &str = ".pg-coverage.json";

/// Environment for the project's commands: each language's package caches
/// under /work, so what the install step fetched is there for the build and
/// test steps that run in fresh containers.
pub fn sandbox_env(project: &ProjectConfig) -> BTreeMap<String, String> {
    let mut env = attestmr_core::languages::sandbox_env(&project.languages);
    env.extend(project.env.clone());
    env
}

/// Docker access for commands that build or run tests: only when the
/// project lists images its tests may start, and never while installing,
/// when the network is open.
pub fn test_docker(
    project: &ProjectConfig,
    network: &Network,
) -> Option<attestmr_sandbox::docker_proxy::DockerAccess> {
    (!project.container_images.is_empty() && !matches!(network, Network::Registries(_))).then(
        || attestmr_sandbox::docker_proxy::DockerAccess {
            images: project.container_images.clone(),
        },
    )
}

/// The services the project's tests need, with the Compose file read from
/// `base`: a merge request cannot change what runs during its own check.
pub fn project_services(
    repo: &Path,
    base: &str,
    project: &ProjectConfig,
) -> Result<Vec<attestmr_sandbox::ServiceSpec>, QualityError> {
    let compose = project
        .compose_file
        .as_deref()
        .and_then(|f| attestmr_analysis::diff::file_at(repo, base, f));
    attestmr_sandbox::services::resolve(project, compose.as_deref()).map_err(QualityError::Config)
}

/// Network for commands that run tests: none, or a private one with the
/// project's services.
pub fn test_network(services: &[attestmr_sandbox::ServiceSpec], shared_localhost: bool) -> Network {
    Network::with_services(services.to_vec(), shared_localhost)
}

/// Default coverage command, report path and format for the project's first language.
pub fn coverage_plan(project: &ProjectConfig) -> Option<(String, String, CoverageFormat)> {
    if let Some(cmd) = &project.coverage_command {
        let report = project
            .coverage_report
            .clone()
            .unwrap_or_else(|| REPORT.to_owned());
        let format = project
            .coverage_format
            .unwrap_or(CoverageFormat::CoveragePy);
        return Some((cmd.clone(), report, format));
    }
    let tests = project.test_commands.join(" && ");
    match project.languages.first()? {
        Language::Python => {
            // The project's own pytest arguments, so a test command narrowed
            // to the related tests is not followed by the whole suite again.
            let args = project
                .test_commands
                .iter()
                .find_map(|c| c.split_once("pytest").map(|(_, a)| a.trim().to_owned()))
                .unwrap_or_else(|| "-q -p no:cacheprovider".to_owned());
            Some((
                format!("python -m coverage run -m pytest {args}; python -m coverage json -q -o /work/{REPORT}"),
                REPORT.to_owned(),
                CoverageFormat::CoveragePy,
            ))
        }
        Language::Typescript | Language::Javascript if !tests.is_empty() => Some((
            format!(
                "./node_modules/.bin/c8 --reporter=json --reports-dir=/work/.pg-cov sh -c {}",
                shell_quote(&tests)
            ),
            ".pg-cov/coverage-final.json".to_owned(),
            CoverageFormat::Istanbul,
        )),
        Language::Rust => Some((
            format!("cargo llvm-cov --json --output-path /work/{REPORT}"),
            REPORT.to_owned(),
            CoverageFormat::LlvmCov,
        )),
        _ => None,
    }
}

fn shell_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

fn image(config: &SandboxConfig, project: &ProjectConfig) -> Result<String, QualityError> {
    let lang = project
        .languages
        .first()
        .copied()
        .unwrap_or(Language::Python);
    config
        .images
        .get(&lang)
        .cloned()
        .ok_or_else(|| QualityError::Config(format!("no sandbox image for {lang:?}")))
}

fn tail(stdout: &str, stderr: &str, redactor: &Redactor) -> String {
    // The sandbox appends each service's log after a failure; the command's
    // own output is what explains a failing test.
    let own = stderr.split("\n--- ").next().unwrap_or(stderr);
    let text = format!("{stdout}\n{own}");
    let lines: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty()).collect();
    let start = lines.len().saturating_sub(40);
    redactor.redact_str(&lines[start..].join("\n"))
}

pub(crate) async fn clone_branch(
    repo: &Path,
    branch: &str,
    into: &Path,
) -> Result<(), QualityError> {
    let out = tokio::process::Command::new("git")
        .args([
            "-c",
            "core.hooksPath=/dev/null",
            "clone",
            "--quiet",
            "--no-hardlinks",
            "--single-branch",
            "--branch",
            branch,
            "--",
        ])
        .arg(repo)
        .arg(into)
        .output()
        .await?;
    if !out.status.success() {
        return Err(QualityError::Config(format!(
            "cannot check out {branch}: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        )));
    }
    // Installed dependencies and caches live in `.pg-*` folders of the
    // checkout; linters that honour git's ignore rules must not check them.
    let exclude = into.join(".git/info/exclude");
    let mut text = std::fs::read_to_string(&exclude).unwrap_or_default();
    text.push_str("\n.pg-*\n");
    let _ = std::fs::write(&exclude, text);
    Ok(())
}

/// Runs everything on a clean checkout of `branch`. Installation has registry
/// access; every other command runs with the network off.
pub async fn run_visible(
    repo: &Path,
    branch: &str,
    project: &ProjectConfig,
    sandbox: &dyn Sandbox,
    config: &SandboxConfig,
    redactor: &Redactor,
    services: &[attestmr_sandbox::ServiceSpec],
) -> Result<VisibleRun, QualityError> {
    let tmp = tempfile::tempdir()?;
    let work = tmp.path().join("work");
    clone_branch(repo, branch, &work).await?;
    let image = image(config, project)?;
    let env = sandbox_env(project);
    let spec = |cmd: &str, network: Network| SandboxSpec {
        image: image.clone(),
        command: vec!["sh".into(), "-c".into(), cmd.to_owned()],
        workdir: work.clone(),
        env: env.clone(),
        docker: test_docker(project, &network),
        network,
        limits: Limits::from_config(config),
        output_limit: config.output_limit_bytes,
        mounts: vec![],
    };

    let mut run = VisibleRun::default();
    let plan: Vec<(CommandKind, &String)> = project
        .install_commands
        .iter()
        .map(|c| (CommandKind::Install, c))
        .chain(
            project
                .build_commands
                .iter()
                .map(|c| (CommandKind::Build, c)),
        )
        .chain(project.test_commands.iter().map(|c| (CommandKind::Test, c)))
        .chain(project.lint_commands.iter().map(|c| (CommandKind::Lint, c)))
        .collect();
    for (kind, cmd) in plan {
        let network = match kind {
            CommandKind::Install => Network::Registries(config.registries.clone()),
            CommandKind::Test => test_network(services, project.shared_localhost),
            _ => Network::Off,
        };
        let out = sandbox.run(&spec(cmd, network)).await?;
        let mut passed = out.success();
        let mut flaky = false;
        let mut flaky_tests = Vec::new();
        let mut failed_tests: Vec<String> = Vec::new();
        // Failing tests are rerun unchanged. A test that fails in some runs
        // and passes in others is flaky and must not make every merge request
        // look broken; one that fails every time is a real failure, even
        // when a flaky test fails next to it.
        if kind == CommandKind::Test && !passed && !out.timed_out {
            let names = |o: &attestmr_sandbox::Output| {
                crate::flaky::failed_tests(&format!("{}\n{}", o.stdout, o.stderr))
            };
            let mut runs = vec![Some(names(&out))];
            for _ in 0..FLAKY_RERUNS {
                let again = sandbox
                    .run(&spec(cmd, test_network(services, project.shared_localhost)))
                    .await?;
                if again.success() {
                    runs.push(None);
                    break;
                }
                runs.push(Some(names(&again)));
            }
            let (tests, only_flaky) = crate::flaky::classify(&runs);
            failed_tests = runs
                .iter()
                .flatten()
                .fold(None::<std::collections::BTreeSet<String>>, |acc, r| {
                    Some(match acc {
                        None => r.clone(),
                        Some(a) => a.intersection(r).cloned().collect(),
                    })
                })
                .map(|s| s.into_iter().collect())
                .unwrap_or_default();
            flaky_tests = tests;
            if runs.iter().any(Option::is_none) || only_flaky {
                passed = true;
                flaky = true;
            }
        }
        run.commands.push(CommandResult {
            kind,
            command: cmd.clone(),
            exit: out.exit_code,
            timed_out: out.timed_out,
            passed,
            tail: tail(&out.stdout, &out.stderr, redactor),
            flaky,
            flaky_tests,
            failed_tests,
        });
        if kind == CommandKind::Install && !passed {
            // Nothing else can run meaningfully without dependencies.
            return Ok(run);
        }
    }

    if let Some((cmd, report, format)) = coverage_plan(project) {
        let out = sandbox
            .run(&spec(
                &cmd,
                test_network(services, project.shared_localhost),
            ))
            .await?;
        run.commands.push(CommandResult {
            kind: CommandKind::Coverage,
            command: cmd,
            exit: out.exit_code,
            timed_out: out.timed_out,
            passed: out.success(),
            tail: tail(&out.stdout, &out.stderr, redactor),
            flaky: false,
            flaky_tests: Vec::new(),
            failed_tests: Vec::new(),
        });
        match std::fs::read_to_string(work.join(&report)) {
            Ok(json) => match parse(format, &json) {
                Ok(map) => run.coverage = Some(map),
                Err(e) => run.coverage_error = Some(e),
            },
            Err(_) => {
                run.coverage_error = Some(format!(
                    "no coverage report at {report}; is the coverage tool installed in the image?"
                ))
            }
        }
    }
    Ok(run)
}
