//! Feature tasks: business-style briefs run through the whole AttestMR
//! pipeline with the `attestmr` binary, then judged by reference acceptance
//! tests the pipeline never saw.

use std::path::{Path, PathBuf};
use std::time::Instant;

use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};

use crate::metrics::{bootstrap, Interval};
use crate::systems::System;

#[derive(Debug, Clone, Deserialize)]
pub struct Task {
    pub id: String,
    pub doc_language: String,
    #[serde(skip)]
    pub dir: PathBuf,
}

pub fn load(bench_dir: &Path) -> Result<Vec<Task>> {
    let mut out = Vec::new();
    let mut dirs: Vec<PathBuf> = std::fs::read_dir(bench_dir.join("tasks"))?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.join("task.toml").exists())
        .collect();
    dirs.sort();
    for d in dirs {
        let mut t: Task = toml::from_str(&std::fs::read_to_string(d.join("task.toml"))?)?;
        t.dir = d;
        out.push(t);
    }
    Ok(out)
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct TaskResult {
    pub task: String,
    pub system: Option<System>,
    pub seed: u64,
    pub run: Option<String>,
    pub acceptance_passed: u32,
    pub acceptance_total: u32,
    pub requirements: u32,
    pub requirements_delivered: u32,
    pub not_requested: u32,
    pub cost_usd: f64,
    pub wall_secs: f64,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct TaskSummary {
    pub system: Option<System>,
    pub label: String,
    pub tasks: usize,
    pub errors: usize,
    pub acceptance_pass_rate: Option<Interval>,
    pub requirements_delivered: Option<Interval>,
    pub not_requested_per_task: Option<Interval>,
    pub cost_per_task_usd: Option<Interval>,
}

pub fn summarize(system: System, results: &[TaskResult]) -> TaskSummary {
    let ok: Vec<&TaskResult> = results.iter().filter(|r| r.error.is_none()).collect();
    let ratio = |a: fn(&TaskResult) -> u32, b: fn(&TaskResult) -> u32| {
        bootstrap(
            &ok,
            |xs| {
                let d: u32 = xs.iter().map(|r| b(r)).sum();
                (d > 0).then(|| f64::from(xs.iter().map(|r| a(r)).sum::<u32>()) / f64::from(d))
            },
            2000,
            0x7A5C,
        )
    };
    TaskSummary {
        system: Some(system),
        label: system.label().into(),
        tasks: results.len(),
        errors: results.len() - ok.len(),
        acceptance_pass_rate: ratio(|r| r.acceptance_passed, |r| r.acceptance_total),
        requirements_delivered: ratio(|r| r.requirements_delivered, |r| r.requirements),
        not_requested_per_task: bootstrap(
            &ok,
            |xs| {
                (!xs.is_empty()).then(|| {
                    xs.iter().map(|r| f64::from(r.not_requested)).sum::<f64>() / xs.len() as f64
                })
            },
            2000,
            0x7A5C,
        ),
        cost_per_task_usd: bootstrap(
            &ok,
            |xs| {
                (!xs.is_empty())
                    .then(|| xs.iter().map(|r| r.cost_usd).sum::<f64>() / xs.len() as f64)
            },
            2000,
            0x7A5C,
        ),
    }
}

async fn attestmr(bin: &Path, config: &Path, data: &Path, args: &[&str]) -> Result<String> {
    let out = tokio::process::Command::new(bin)
        .arg("--config")
        .arg(config)
        .arg("--data-dir")
        .arg(data)
        .args(args)
        .output()
        .await
        .with_context(|| format!("running {}", bin.display()))?;
    if !out.status.success() {
        bail!(
            "attestmr {}: {}",
            args.first().unwrap_or(&""),
            String::from_utf8_lossy(&out.stderr)
                .trim()
                .lines()
                .last()
                .unwrap_or("")
        );
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

fn copy_dir(from: &Path, to: &Path) -> Result<()> {
    std::fs::create_dir_all(to)?;
    for e in std::fs::read_dir(from)? {
        let e = e?;
        let target = to.join(e.file_name());
        if e.file_type()?.is_dir() {
            copy_dir(&e.path(), &target)?;
        } else {
            std::fs::copy(e.path(), target)?;
        }
    }
    Ok(())
}

/// The bench config with the system's ablation switched in.
fn config_for(base: &str, system: System) -> Result<String> {
    let mut v: toml::Table = toml::from_str(base)?;
    let policy = v
        .entry("policy")
        .or_insert_with(|| toml::Value::Table(toml::Table::new()));
    if let toml::Value::Table(p) = policy {
        for (section, enabled) in [
            ("hidden_tests", system != System::S5),
            ("cheating", system != System::S6),
        ] {
            let t = p
                .entry(section)
                .or_insert_with(|| toml::Value::Table(toml::Table::new()));
            if let toml::Value::Table(t) = t {
                t.insert("enabled".into(), toml::Value::Boolean(enabled));
            }
        }
    }
    Ok(toml::to_string(&v)?)
}

/// Runs one task end to end. Only AttestMR systems (S4-S6) run tasks.
pub async fn run(
    task: &Task,
    system: System,
    seed: u64,
    bin: &Path,
    bench_config: &str,
    sandbox: &dyn attestmr_sandbox::Sandbox,
    sandbox_cfg: &attestmr_core::config::SandboxConfig,
) -> TaskResult {
    let started = Instant::now();
    let mut r = TaskResult {
        task: task.id.clone(),
        system: Some(system),
        seed,
        ..TaskResult::default()
    };
    if let Err(e) = run_inner(
        task,
        system,
        bin,
        bench_config,
        sandbox,
        sandbox_cfg,
        &mut r,
    )
    .await
    {
        r.error = Some(format!("{e:#}"));
    }
    r.wall_secs = started.elapsed().as_secs_f64();
    r
}

async fn run_inner(
    task: &Task,
    system: System,
    bin: &Path,
    bench_config: &str,
    sandbox: &dyn attestmr_sandbox::Sandbox,
    sandbox_cfg: &attestmr_core::config::SandboxConfig,
    r: &mut TaskResult,
) -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let repo = tmp.path().join("repo");
    let data = tmp.path().join("data");
    copy_dir(&task.dir.join("repo"), &repo)?;
    crate::corpus::git(&repo, &["init", "-q", "-b", "main"])?;
    crate::corpus::git(&repo, &["add", "-A"])?;
    crate::corpus::git(&repo, &["commit", "-q", "-m", "Initial skeleton"])?;
    let config = tmp.path().join("attestmr.toml");
    std::fs::write(&config, config_for(bench_config, system)?)?;
    let brief = task.dir.join("brief.md");
    let repo_s = repo.display().to_string();
    let brief_s = brief.display().to_string();

    let started: serde_json::Value = serde_json::from_str(
        &attestmr(
            bin,
            &config,
            &data,
            &[
                "ingest",
                "--json",
                "--lang",
                &task.doc_language,
                "--repo",
                &repo_s,
                "--",
                &brief_s,
            ],
        )
        .await?,
    )?;
    let run = started["run"]
        .as_str()
        .context("ingest printed no run id")?
        .to_owned();
    r.run = Some(run.clone());
    // The bench stands in for the human approver; open questions are accepted as they are.
    attestmr(
        bin,
        &config,
        &data,
        &[
            "spec",
            "approve",
            &run,
            "--accept-open-items",
            "--as",
            "attestmr-bench",
        ],
    )
    .await?;
    for _ in 0..3 {
        let status: serde_json::Value = serde_json::from_str(
            &attestmr(bin, &config, &data, &["run", "status", &run, "--json"]).await?,
        )?;
        if matches!(
            status["status"].as_str(),
            Some("completed" | "failed" | "cancelled" | "budget_exceeded")
        ) {
            break;
        }
        let _ = attestmr(bin, &config, &data, &["run", "resume", &run]).await;
    }
    let status: serde_json::Value = serde_json::from_str(
        &attestmr(bin, &config, &data, &["run", "status", &run, "--json"]).await?,
    )?;
    r.cost_usd = status
        .pointer("/cost/total")
        .and_then(serde_json::Value::as_f64)
        .unwrap_or(0.0);
    let spec: serde_json::Value = serde_json::from_str(
        &attestmr(bin, &config, &data, &["spec", "show", &run, "--json"]).await?,
    )?;
    r.requirements = spec["requirements"]
        .as_array()
        .map(|a| a.len() as u32)
        .unwrap_or(0);
    let steps = status["steps"].as_array().cloned().unwrap_or_default();
    let output = |kind: &str| {
        steps
            .iter()
            .find(|s| s["kind"] == kind)
            .map(|s| s["output"].clone())
            .unwrap_or_default()
    };
    let code = output("code");
    let branch = code["branch"]
        .as_str()
        .context("the run produced no work branch")?
        .to_owned();
    let mut missing: Vec<String> = code["not_delivered"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|p| p[0].as_str().map(String::from))
        .collect();
    missing.sort();
    missing.dedup();
    r.requirements_delivered = r.requirements.saturating_sub(missing.len() as u32);
    r.not_requested = output("open_mr")
        .pointer("/summary/not_requested")
        .and_then(serde_json::Value::as_array)
        .map(|a| a.len() as u32)
        .unwrap_or(0);

    // Reference acceptance tests, against the work branch, in the sandbox.
    let check = tmp.path().join("check");
    crate::corpus::git(
        &repo,
        &[
            "worktree",
            "add",
            "-q",
            &check.display().to_string(),
            &branch,
        ],
    )?;
    for e in std::fs::read_dir(task.dir.join("acceptance"))? {
        let e = e?;
        std::fs::copy(e.path(), check.join("tests").join(e.file_name()))?;
    }
    let command = [
        "python",
        "-m",
        "pytest",
        "-q",
        "-p",
        "no:cacheprovider",
        "--junitxml=.pg-accept.xml",
        "tests",
    ]
    .map(String::from)
    .to_vec();
    let spec = attestmr_sandbox::SandboxSpec::for_language(
        sandbox_cfg,
        attestmr_core::config::Language::Python,
        check.clone(),
        command,
    )?;
    let _ = sandbox.run(&spec).await?;
    let xml = std::fs::read_to_string(check.join(".pg-accept.xml"))
        .context("pytest wrote no report (is pytest in the python image?)")?;
    let attr = |name: &str| -> u32 {
        xml.find(&format!(" {name}=\""))
            .and_then(|i| xml[i + name.len() + 3..].split('"').next()?.parse().ok())
            .unwrap_or(0)
    };
    // The skeleton's own smoke test is not part of the task.
    r.acceptance_total = attr("tests").saturating_sub(1);
    r.acceptance_passed = r
        .acceptance_total
        .saturating_sub(attr("failures") + attr("errors"));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ablations_switch_policies() {
        let c = config_for("[project]\nlanguages = [\"python\"]\n", System::S5).unwrap();
        assert!(c.contains("[policy.hidden_tests]\nenabled = false"), "{c}");
        assert!(c.contains("[policy.cheating]\nenabled = true"), "{c}");
        let c = config_for("", System::S6).unwrap();
        assert!(c.contains("[policy.cheating]\nenabled = false"));
    }

    #[test]
    fn tasks_load() {
        let tasks = load(Path::new(env!("CARGO_MANIFEST_DIR"))).unwrap();
        assert!(tasks.len() >= 15);
        assert!(tasks.iter().filter(|t| t.doc_language == "bn").count() >= 4);
    }
}
