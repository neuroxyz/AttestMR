//! Proof verification. A proof counts only if it fails on the change for the
//! reason it claims, every time, and asserts what the cited requirement says.

use std::path::{Path, PathBuf};

use async_trait::async_trait;
use attestmr_core::config::SandboxConfig;
use attestmr_core::Role;
use attestmr_llm::{
    complete_structured, untrusted_block, CompletionRequest, LlmProvider, DATA_POLICY,
};
use attestmr_sandbox::{Limits, Network, Sandbox, SandboxSpec};
use attestmr_spec::hidden::workspace::{outcomes, run_tests, write_tests, Outcome, RunPlan};
use attestmr_spec::hidden::{HiddenTest, TestLanguage};
use attestmr_spec::Spec;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::model::{ExpectedSignal, Proof, ReviewFinding};

/// Why a proof run ended the way it did.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RunOutcome {
    /// Failed by assertion (or a repro showed its expected signal): the defect.
    Reproduced,
    /// Passed (or a repro did not show its signal): no defect shown.
    NotReproduced,
    ImportError(String),
    SyntaxError(String),
    MissingFixture(String),
    Timeout,
    Other(String),
}

impl RunOutcome {
    fn invalid(&self) -> Option<String> {
        match self {
            RunOutcome::ImportError(m) => Some(format!("import error: {m}")),
            RunOutcome::SyntaxError(m) => Some(format!("syntax error: {m}")),
            RunOutcome::MissingFixture(m) => Some(format!("missing fixture: {m}")),
            RunOutcome::Timeout => Some("timed out".into()),
            RunOutcome::Other(m) => Some(format!("failed for another reason: {m}")),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Revision {
    Head,
    Base,
}

/// Runs one proof against one revision.
#[async_trait]
pub trait ProofRunner: Send + Sync {
    async fn run(&self, proof: &Proof, revision: Revision) -> RunOutcome;
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "verdict", rename_all = "snake_case")]
pub enum Verdict {
    /// Fails on head by assertion, every run, and matches the requirement.
    Verified {
        regression: bool,
    },
    /// Shows nothing on head.
    NotReproduced,
    Flaky,
    /// Failed for a reason other than the defect, even after one repair.
    Invalid {
        reason: String,
    },
    /// The judge found the asserted behaviour does not follow from the requirement.
    WrongExpectation {
        reason: String,
    },
    /// No executable proof (allowed only for maintainability and api_contract).
    Unproven,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct JudgeVerdict {
    /// The proof's expected value or behaviour follows from the cited requirement or rule.
    pub consistent: bool,
    pub reason: String,
}

pub struct VerifyContext<'a> {
    pub runner: &'a dyn ProofRunner,
    pub judge: Option<&'a dyn LlmProvider>,
    /// The reviewer that wrote the finding, for one repair attempt.
    pub author: Option<&'a dyn LlmProvider>,
    pub author_role: Role,
    pub spec: &'a Spec,
    pub runs: u32,
}

async fn check_runs(proof: &Proof, ctx: &VerifyContext<'_>) -> Result<bool, Verdict> {
    let first = ctx.runner.run(proof, Revision::Head).await;
    if let Some(reason) = first.invalid() {
        return Err(Verdict::Invalid { reason });
    }
    if first == RunOutcome::NotReproduced {
        return Err(Verdict::NotReproduced);
    }
    for _ in 1..ctx.runs.max(1) {
        if ctx.runner.run(proof, Revision::Head).await != RunOutcome::Reproduced {
            return Err(Verdict::Flaky);
        }
    }
    // A proof that passes on the base shows a regression introduced here.
    Ok(ctx.runner.run(proof, Revision::Base).await == RunOutcome::NotReproduced)
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
struct Repaired {
    proof: Proof,
}

async fn repair(finding: &ReviewFinding, reason: &str, ctx: &VerifyContext<'_>) -> Option<Proof> {
    let author = ctx.author?;
    let req = CompletionRequest::new(ctx.author_role)
        .system(format!("{}\n\n{DATA_POLICY}", crate::inputs::REVIEW_RULES))
        .user(format!(
            "Your proof for this finding did not run cleanly. Fix the proof only; keep the claim.\n\nFinding:\n{}\n\nProblem:\n{}\n\nReturn {{\"proof\": ...}} as JSON.",
            untrusted_block("your finding", &serde_json::to_string_pretty(finding).unwrap_or_default()),
            untrusted_block("verification output", reason)
        ));
    complete_structured::<Repaired>(author, req)
        .await
        .ok()
        .map(|r| r.value.proof)
}

async fn judge(finding: &ReviewFinding, ctx: &VerifyContext<'_>) -> Option<JudgeVerdict> {
    let judge = ctx.judge?;
    let requirement = finding
        .requirement_ref
        .as_ref()
        .and_then(|id| ctx.spec.requirement(id))
        .map(|r| serde_json::to_string_pretty(r).unwrap_or_default())
        .unwrap_or_else(|| "(no requirement cited; judge against general correctness)".into());
    let req = CompletionRequest::new(Role::Judge)
        .system(format!(
            "You check one code-review proof. Decide whether the behaviour the proof asserts (its expected values) follows \
             from the cited requirement or from a general correctness rule. A proof that expects a value the requirement \
             does not imply is inconsistent, even if it fails on the code.\n\n{DATA_POLICY}"
        ))
        .user(format!(
            "Requirement:\n{}\n\nFinding and proof:\n{}",
            untrusted_block("requirement", &requirement),
            untrusted_block("finding", &serde_json::to_string_pretty(finding).unwrap_or_default())
        ));
    complete_structured::<JudgeVerdict>(judge, req)
        .await
        .ok()
        .map(|j| j.value)
}

/// Verifies a finding's proof, with one repair attempt for invalid proofs.
/// Returns the verdict and the proof that was finally checked.
pub async fn verify(finding: &ReviewFinding, ctx: &VerifyContext<'_>) -> (Verdict, Proof) {
    if matches!(finding.proof, Proof::None)
        || matches!(
            &finding.proof,
            Proof::ScannerRef {
                exploit_test: None,
                ..
            }
        )
    {
        return (Verdict::Unproven, finding.proof.clone());
    }
    let mut proof = finding.proof.clone();
    let mut outcome = check_runs(&proof, ctx).await;
    if let Err(Verdict::Invalid { reason }) = &outcome {
        match repair(finding, reason, ctx).await {
            Some(p) if !matches!(p, Proof::None) => {
                proof = p;
                outcome = check_runs(&proof, ctx).await;
            }
            _ => {}
        }
    }
    let regression = match outcome {
        Ok(r) => r,
        Err(v) => return (v, proof),
    };
    let checked = ReviewFinding {
        proof: proof.clone(),
        ..finding.clone()
    };
    match judge(&checked, ctx).await {
        Some(j) if !j.consistent => (Verdict::WrongExpectation { reason: j.reason }, proof),
        _ => (Verdict::Verified { regression }, proof),
    }
}

/// The test file a counterexample becomes.
pub fn counterexample_test(
    language: TestLanguage,
    function: &str,
    input: &serde_json::Value,
    expected: &serde_json::Value,
) -> String {
    let (module, func) = function
        .rsplit_once(['.', ':'])
        .map(|(m, f)| (m.trim_end_matches(':'), f))
        .unwrap_or(("", function));
    let args = match input {
        serde_json::Value::Array(_) => input.clone(),
        other => serde_json::Value::Array(vec![other.clone()]),
    };
    match language {
        TestLanguage::Python => {
            // JSON text embedded as a Python string literal and decoded at run time,
            // so values round-trip exactly.
            let a = serde_json::to_string(&args.to_string()).unwrap_or_default();
            let e = serde_json::to_string(&expected.to_string()).unwrap_or_default();
            format!("import json\nfrom {module} import {func}\n\n\ndef test_proof():\n    assert {func}(*json.loads({a})) == json.loads({e})\n")
        }
        TestLanguage::TypeScript => format!(
            "import {{ {func} }} from \"../{}\";\n\nit(\"proof\", () => {{\n  expect({func}(...{args})).toEqual({expected});\n}});\n",
            module.replace('.', "/")
        ),
    }
}

/// Runs proofs in the sandbox against checkouts of head and base.
pub struct SandboxRunner<'a> {
    pub sandbox: &'a dyn Sandbox,
    pub config: &'a SandboxConfig,
    pub language: TestLanguage,
    pub head: PathBuf,
    pub base: PathBuf,
    /// Proofs in the project's own language and build, for repositories
    /// that are not Python or TypeScript.
    pub native: Option<&'a crate::native_proof::NativeSet>,
}

fn classify(outcome: Option<&Outcome>, timed_out: bool) -> RunOutcome {
    if timed_out {
        return RunOutcome::Timeout;
    }
    match outcome {
        Some(Outcome::Passed) => RunOutcome::NotReproduced,
        Some(Outcome::Failed { message }) => {
            if message.contains("fixture '") && message.contains("not found") {
                RunOutcome::MissingFixture(message.lines().next().unwrap_or("").into())
            } else if message.contains("AssertionError")
                || message.contains("assert ")
                || message.contains("expected")
            {
                RunOutcome::Reproduced
            } else if message.contains("ModuleNotFoundError")
                || message.contains("ImportError")
                || message.contains("Cannot find module")
            {
                RunOutcome::ImportError(message.lines().next().unwrap_or("").into())
            } else {
                RunOutcome::Other(
                    message
                        .lines()
                        .next()
                        .unwrap_or("")
                        .chars()
                        .take(300)
                        .collect(),
                )
            }
        }
        Some(Outcome::Error { message }) => {
            if message.contains("SyntaxError") {
                RunOutcome::SyntaxError(message.lines().next().unwrap_or("").into())
            } else if message.contains("fixture '") {
                RunOutcome::MissingFixture(message.lines().next().unwrap_or("").into())
            } else {
                RunOutcome::ImportError(
                    message
                        .lines()
                        .next()
                        .unwrap_or("")
                        .chars()
                        .take(300)
                        .collect(),
                )
            }
        }
        Some(Outcome::Skipped) => RunOutcome::Other("skipped".into()),
        None => RunOutcome::Other("no result".into()),
    }
}

fn safe_relative(p: &str) -> bool {
    let path = Path::new(p);
    !p.is_empty()
        && path.is_relative()
        && path
            .components()
            .all(|c| matches!(c, std::path::Component::Normal(_)))
}

impl SandboxRunner<'_> {
    async fn run_test(&self, code: &str, root: &Path) -> RunOutcome {
        let key = match self.language {
            TestLanguage::Python => "test_pg_proof",
            TestLanguage::TypeScript => "pg_proof",
        };
        let tmp = match tempfile::tempdir() {
            Ok(t) => t,
            Err(e) => return RunOutcome::Other(e.to_string()),
        };
        let work = tmp.path().join("work");
        if copy_tree(root, &work).is_err() {
            return RunOutcome::Other("cannot prepare checkout".into());
        }
        let test = HiddenTest {
            key: key.into(),
            requirement: "REQ-000".into(),
            criterion: 1,
            code: code.to_owned(),
        };
        if write_tests(&work, self.language, &[&test]).is_err() {
            return RunOutcome::Other("cannot write proof".into());
        }
        match run_tests(
            self.sandbox,
            self.config,
            self.language,
            &work,
            &RunPlan::default(),
        )
        .await
        {
            Ok((out, junit)) => classify(
                outcomes(junit.as_deref(), &[&test], self.language).get(key),
                out.timed_out,
            ),
            Err(e) => RunOutcome::Other(e.to_string()),
        }
    }

    async fn run_repro(
        &self,
        command: &str,
        files: &[crate::model::ReproFile],
        signal: &ExpectedSignal,
        root: &Path,
    ) -> RunOutcome {
        let Ok(tmp) = tempfile::tempdir() else {
            return RunOutcome::Other("tempdir".into());
        };
        let work = tmp.path().join("work");
        if copy_tree(root, &work).is_err() {
            return RunOutcome::Other("cannot prepare checkout".into());
        }
        for f in files {
            if !safe_relative(&f.path) {
                return RunOutcome::Other(format!("unsafe path {:?}", f.path));
            }
            let p = work.join(&f.path);
            if let Some(parent) = p.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            if std::fs::write(&p, &f.content).is_err() {
                return RunOutcome::Other("cannot write repro file".into());
            }
        }
        let lang = match self.language {
            TestLanguage::Python => attestmr_core::config::Language::Python,
            TestLanguage::TypeScript => attestmr_core::config::Language::Typescript,
        };
        let image = self
            .config
            .images
            .get(&lang)
            .cloned()
            .unwrap_or_else(|| "python:3.13-slim".into());
        let spec = SandboxSpec {
            image,
            command: vec!["sh".into(), "-c".into(), command.to_owned()],
            workdir: work,
            env: [("PYTHONPATH".to_owned(), "/work:/work/src".to_owned())].into(),
            network: Network::Off,
            limits: Limits {
                timeout: std::time::Duration::from_secs(120),
                ..Limits::from_config(self.config)
            },
            output_limit: 64 * 1024,
            mounts: vec![],
            docker: None,
        };
        match self.sandbox.run(&spec).await {
            Ok(out) if out.timed_out => RunOutcome::Timeout,
            Ok(out) => signal_outcome(&out, signal),
            Err(e) => RunOutcome::Other(e.to_string()),
        }
    }
}

/// Whether a repro script's run showed the signal it promised.
fn signal_outcome(out: &attestmr_sandbox::Output, signal: &ExpectedSignal) -> RunOutcome {
    let reproduced = match (
        &signal.exit_code,
        &signal.stdout_contains,
        &signal.stderr_contains,
    ) {
        // No signal named: any failure counts.
        (None, None, None) => !out.success(),
        (code, stdout, stderr) => {
            code.is_none_or(|c| out.exit_code == Some(c))
                && stdout
                    .as_ref()
                    .is_none_or(|s| out.stdout.contains(s.as_str()))
                && stderr
                    .as_ref()
                    .is_none_or(|s| out.stderr.contains(s.as_str()))
        }
    };
    if reproduced {
        RunOutcome::Reproduced
    } else {
        RunOutcome::NotReproduced
    }
}

pub(crate) fn copy_tree(from: &Path, to: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(to)?;
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        let name = entry.file_name();
        if name == ".git" {
            continue;
        }
        let ty = entry.file_type()?;
        if ty.is_dir() {
            copy_tree(&entry.path(), &to.join(&name))?;
        } else if ty.is_file() {
            std::fs::copy(entry.path(), to.join(&name))?;
        }
    }
    Ok(())
}

#[async_trait]
impl ProofRunner for SandboxRunner<'_> {
    async fn run(&self, proof: &Proof, revision: Revision) -> RunOutcome {
        let root = match revision {
            Revision::Head => self.head.clone(),
            Revision::Base => self.base.clone(),
        };
        if let Some(set) = self.native {
            let python_or_ts = |l: &str| {
                matches!(
                    l.to_ascii_lowercase().as_str(),
                    "python" | "typescript" | "javascript"
                )
            };
            match proof {
                Proof::FailingTest {
                    code,
                    path: Some(path),
                    ..
                } => {
                    // A proof in a Python or TypeScript component runs as
                    // pytest or vitest below.
                    if let Some(native) = set.pick(path) {
                        return native
                            .run_test(&root, revision, path, code, self.sandbox, self.config)
                            .await;
                    }
                }
                Proof::FailingTest {
                    path: None,
                    language,
                    ..
                } if !python_or_ts(language) => {
                    return RunOutcome::Other(
                        "a test in this repository's language needs a `path` for the file".into(),
                    );
                }
                Proof::Counterexample { .. } if set.pick("").is_some() => {
                    return RunOutcome::Other(
                        "write the counterexample as a FailingTest in this repository's test framework".into(),
                    );
                }
                Proof::ReproScript {
                    command,
                    files,
                    expected_signal,
                } => {
                    if let Some(native) = set.default_runner() {
                        return match native
                            .run_script(&root, revision, command, files, self.sandbox, self.config)
                            .await
                        {
                            Ok(out) if out.timed_out => RunOutcome::Timeout,
                            Ok(out) => signal_outcome(&out, expected_signal),
                            Err(o) => o,
                        };
                    }
                }
                _ => {}
            }
        }
        match proof {
            Proof::FailingTest { code, .. }
            | Proof::ScannerRef {
                exploit_test: Some(code),
                ..
            } => self.run_test(code, &root).await,
            Proof::Counterexample {
                function,
                input,
                expected,
                ..
            } => {
                self.run_test(
                    &counterexample_test(self.language, function, input, expected),
                    &root,
                )
                .await
            }
            Proof::ReproScript {
                command,
                files,
                expected_signal,
            } => self.run_repro(command, files, expected_signal, &root).await,
            Proof::ScannerRef {
                exploit_test: None, ..
            }
            | Proof::None => RunOutcome::Other("no executable proof".into()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counterexamples_become_tests() {
        let py = counterexample_test(
            TestLanguage::Python,
            "pricing.discount",
            &serde_json::json!([100, "GOLD"]),
            &serde_json::json!(80),
        );
        assert!(
            py.contains("from pricing import discount")
                && py.contains("json.loads(\"[100,\\\"GOLD\\\"]\")"),
            "{py}"
        );
        let ts = counterexample_test(
            TestLanguage::TypeScript,
            "src.cart.total",
            &serde_json::json!([[1, 2]]),
            &serde_json::json!(3),
        );
        assert!(
            ts.contains("import { total } from \"../src/cart\"")
                && ts.contains("expect(total(...[[1,2]])).toEqual(3)"),
            "{ts}"
        );
    }

    #[test]
    fn failure_classes() {
        let f = |m: &str| Outcome::Failed { message: m.into() };
        assert_eq!(
            classify(Some(&f("AssertionError: assert 70 == 80")), false),
            RunOutcome::Reproduced
        );
        assert!(matches!(
            classify(Some(&f("ModuleNotFoundError: No module named 'x'")), false),
            RunOutcome::ImportError(_)
        ));
        assert!(matches!(
            classify(Some(&f("fixture 'db' not found")), false),
            RunOutcome::MissingFixture(_)
        ));
        assert!(matches!(
            classify(
                Some(&Outcome::Error {
                    message: "SyntaxError: invalid syntax".into()
                }),
                false
            ),
            RunOutcome::SyntaxError(_)
        ));
        assert_eq!(
            classify(Some(&Outcome::Passed), false),
            RunOutcome::NotReproduced
        );
        assert_eq!(classify(None, true), RunOutcome::Timeout);
        assert!(
            !safe_relative("../etc/passwd")
                && !safe_relative("/abs")
                && safe_relative("scripts/repro.py")
        );
    }
}
