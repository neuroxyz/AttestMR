//! Runs the scanners in the sandbox and normalises their output.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use attestmr_core::config::{SandboxConfig, SecurityConfig};
use attestmr_core::Redactor;
use attestmr_sandbox::{Limits, Network, Output, Sandbox, SandboxSpec};

use crate::finding::{Finding, ToolRun};
use crate::{parsers, sarif, SecurityError};

/// Lockfiles OSV-Scanner understands, by file name.
pub const LOCKFILES: &[&str] = &[
    "requirements.txt",
    "poetry.lock",
    "Pipfile.lock",
    "pdm.lock",
    "uv.lock",
    "package-lock.json",
    "yarn.lock",
    "pnpm-lock.yaml",
    "bun.lock",
    "Cargo.lock",
];

pub struct ScanInput<'a> {
    /// Checkout of the work branch (with history back to the merge base).
    pub head: &'a Path,
    /// Checkout of the base, for baseline comparison.
    pub base: &'a Path,
    /// Commit where the branch forked; secrets are searched in commits after it.
    pub merge_base: &'a str,
    /// Changed, non-deleted files.
    pub changed: &'a [String],
}

#[derive(Debug, Default)]
pub struct ScanResult {
    pub findings: Vec<Finding>,
    pub tools: Vec<ToolRun>,
}

fn file_name(p: &str) -> &str {
    p.rsplit('/').next().unwrap_or(p)
}

fn is_test(p: &str) -> bool {
    p.split('/')
        .any(|c| matches!(c, "tests" | "test" | "__tests__"))
        || file_name(p).starts_with("test_")
        || p.contains(".test.")
        || p.contains(".spec.")
}

/// The argv for every scanner run, kept pure for snapshot tests.
pub fn commands(
    cfg: &SecurityConfig,
    input_changed: &[String],
) -> Vec<(&'static str, Vec<String>)> {
    let mut out: Vec<(&'static str, Vec<String>)> = Vec::new();
    let s = |v: &[&str]| v.iter().map(|x| (*x).to_owned()).collect::<Vec<_>>();
    let sources: Vec<String> = input_changed
        .iter()
        .filter(|f| !is_test(f))
        .cloned()
        .collect();
    if cfg.images.contains_key("semgrep") && !sources.is_empty() {
        let mut argv = s(&[
            "semgrep",
            "scan",
            "--metrics=off",
            "--disable-version-check",
            "--sarif",
            "--sarif-output=/work/.pg-semgrep.sarif",
        ]);
        for c in &cfg.semgrep_configs {
            argv.push(format!("--config={c}"));
        }
        argv.extend(sources.iter().cloned());
        out.push(("semgrep", argv));
    }
    if cfg.images.contains_key("gitleaks") {
        // Placeholder MERGE_BASE is filled in by `run`.
        out.push((
            "gitleaks",
            s(&[
                "gitleaks",
                "git",
                "--log-opts=MERGE_BASE..HEAD",
                "--report-format",
                "sarif",
                "--report-path",
                "/work/.pg-gitleaks.sarif",
                "--redact",
                "--no-banner",
                "--exit-code",
                "0",
                "/work",
            ]),
        ));
    }
    let py: Vec<String> = sources
        .iter()
        .filter(|f| f.ends_with(".py"))
        .cloned()
        .collect();
    if cfg.images.contains_key("bandit") && !py.is_empty() {
        let mut argv = s(&["bandit", "-q", "-f", "json", "-o", "/work/.pg-bandit.json"]);
        argv.extend(py);
        out.push(("bandit", argv));
    }
    let js: Vec<String> = sources
        .iter()
        .filter(|f| {
            [".js", ".jsx", ".ts", ".tsx", ".mjs", ".cjs"]
                .iter()
                .any(|e| f.ends_with(e))
        })
        .cloned()
        .collect();
    if cfg.images.contains_key("eslint") && !js.is_empty() {
        let mut argv = s(&[
            "eslint",
            "-c",
            "/work/.pg-eslint.config.cjs",
            "-f",
            "json",
            "-o",
            "/work/.pg-eslint.json",
        ]);
        argv.extend(js);
        out.push(("eslint", argv));
    }
    out
}

const ESLINT_CONFIG: &str = "const security = require('eslint-plugin-security');\nmodule.exports = [security.configs.recommended];\n";

struct Ctx<'a> {
    cfg: &'a SecurityConfig,
    sandbox: &'a dyn Sandbox,
    sandbox_cfg: &'a SandboxConfig,
}

impl Ctx<'_> {
    async fn run(
        &self,
        tool: &str,
        workdir: &Path,
        argv: Vec<String>,
        env: BTreeMap<String, String>,
    ) -> Result<Output, SecurityError> {
        let image = self
            .cfg
            .images
            .get(tool)
            .cloned()
            .ok_or_else(|| SecurityError::Config(format!("no image for {tool}")))?;
        let network = match self.cfg.hosts.get(tool) {
            Some(h) if !h.is_empty() => Network::Registries(h.clone()),
            _ => Network::Off,
        };
        Ok(self
            .sandbox
            .run(&SandboxSpec {
                image,
                command: argv,
                workdir: workdir.to_path_buf(),
                env,
                network,
                limits: Limits {
                    timeout: Duration::from_secs(900),
                    ..Limits::from_config(self.sandbox_cfg)
                },
                output_limit: 8 * 1024 * 1024,
                mounts: vec![],
                docker: None,
            })
            .await?)
    }

    async fn version(&self, tool: &str, workdir: &Path) -> Option<String> {
        let argv: Vec<String> = match tool {
            "cargo-audit" => vec!["cargo".into(), "audit".into(), "--version".into()],
            "gitleaks" => vec!["gitleaks".into(), "version".into()],
            other => vec![other.into(), "--version".into()],
        };
        let out = self.run(tool, workdir, argv, BTreeMap::new()).await.ok()?;
        out.success().then(|| {
            out.stdout
                .lines()
                .chain(out.stderr.lines())
                .find(|l| !l.trim().is_empty())
                .unwrap_or("")
                .trim()
                .to_owned()
        })
    }
}

fn read(dir: &Path, name: &str) -> Option<String> {
    std::fs::read_to_string(dir.join(name)).ok()
}

/// Lockfiles present in a checkout, relative paths, at most three levels deep.
pub fn lockfiles(root: &Path) -> Vec<String> {
    fn walk(root: &Path, dir: &Path, depth: usize, out: &mut Vec<String>) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for e in entries.flatten() {
            let p = e.path();
            let name = e.file_name().to_string_lossy().to_string();
            if name.starts_with('.') || name == "node_modules" || name == "target" {
                continue;
            }
            if p.is_dir() && depth < 3 {
                walk(root, &p, depth + 1, out);
            } else if LOCKFILES.contains(&name.as_str()) {
                if let Ok(rel) = p.strip_prefix(root) {
                    out.push(rel.to_string_lossy().replace('\\', "/"));
                }
            }
        }
    }
    let mut out = Vec::new();
    walk(root, root, 0, &mut out);
    out.sort();
    out
}

/// Lines either side of an added line that still count as part of it, for
/// findings that start just before the changed code.
const LINE_SLACK: u32 = 2;

/// Line numbers in `head` that are new compared with `base`, by content.
fn added_lines(base: &str, head: &str) -> std::collections::BTreeSet<u32> {
    let mut counts: std::collections::BTreeMap<&str, usize> = std::collections::BTreeMap::new();
    for l in base.lines() {
        *counts.entry(l.trim()).or_default() += 1;
    }
    let mut out = std::collections::BTreeSet::new();
    for (i, l) in head.lines().enumerate() {
        match counts.get_mut(l.trim()) {
            Some(n) if *n > 0 => *n -= 1,
            _ => {
                out.insert(i as u32 + 1);
            }
        }
    }
    out
}

fn on_added_line(input: &ScanInput<'_>, f: &Finding) -> bool {
    let Some(line) = f.line else { return true };
    let Ok(head) = std::fs::read_to_string(input.head.join(&f.file)) else {
        return true;
    };
    let base = std::fs::read_to_string(input.base.join(&f.file)).unwrap_or_default();
    added_lines(&base, &head)
        .range(line.saturating_sub(LINE_SLACK)..=line + LINE_SLACK)
        .next()
        .is_some()
}

pub async fn run(
    cfg: &SecurityConfig,
    sandbox: &dyn Sandbox,
    sandbox_cfg: &SandboxConfig,
    redactor: &Redactor,
    input: &ScanInput<'_>,
) -> Result<ScanResult, SecurityError> {
    let ctx = Ctx {
        cfg,
        sandbox,
        sandbox_cfg,
    };
    let mut result = ScanResult::default();
    std::fs::write(input.head.join(".pg-eslint.config.cjs"), ESLINT_CONFIG)?;

    for (tool, mut argv) in commands(cfg, input.changed) {
        for a in &mut argv {
            *a = a.replace("MERGE_BASE", input.merge_base);
        }
        let mut env = BTreeMap::new();
        if tool == "eslint" {
            env.insert("NODE_PATH".to_owned(), cfg.eslint_node_path.clone());
        }
        let out = ctx.run(tool, input.head, argv, env).await?;
        let parsed = match tool {
            "semgrep" => read(input.head, ".pg-semgrep.sarif")
                .map(|t| sarif::import(&t, redactor).map(|(f, _)| f)),
            "gitleaks" => read(input.head, ".pg-gitleaks.sarif")
                .map(|t| sarif::import(&t, redactor).map(|(f, _)| f)),
            "bandit" => read(input.head, ".pg-bandit.json").map(|t| parsers::bandit(&t, redactor)),
            "eslint" => read(input.head, ".pg-eslint.json")
                .map(|t| parsers::eslint(&t, redactor, Some("security/"))),
            _ => None,
        };
        let (ok, note) = match parsed {
            // Gitleaks already scans only the new commits.
            Some(Ok(f)) if tool == "gitleaks" => {
                result.findings.extend(f);
                (true, None)
            }
            Some(Ok(f)) => {
                // Problems on lines this change did not touch were there
                // before; they are not this merge request's to fix.
                let (new, old): (Vec<Finding>, Vec<Finding>) =
                    f.into_iter().partition(|x| on_added_line(input, x));
                result.findings.extend(new);
                let note = (!old.is_empty())
                    .then(|| format!("{} finding(s) on unchanged lines left out", old.len()));
                (true, note)
            }
            Some(Err(e)) => (false, Some(e)),
            None => (
                false,
                Some(format!(
                    "no report (exit {:?}): {}",
                    out.exit_code,
                    redactor.redact_str(out.stderr.lines().last().unwrap_or(""))
                )),
            ),
        };
        result.tools.push(ToolRun {
            tool: tool.to_owned(),
            version: ctx.version(tool, input.head).await,
            ok,
            note,
        });
    }

    // Dependency vulnerabilities: base and head, report only what is new.
    let lock_changed = input
        .changed
        .iter()
        .any(|f| LOCKFILES.contains(&file_name(f)));
    if lock_changed && cfg.images.contains_key("osv-scanner") {
        let mut sets = Vec::new();
        for root in [input.base, input.head] {
            let locks = lockfiles(root);
            if locks.is_empty() {
                sets.push(Default::default());
                continue;
            }
            let mut argv: Vec<String> = vec!["osv-scanner".into(), "scan".into()];
            for l in &locks {
                argv.push("-L".into());
                argv.push(format!("/work/{l}"));
            }
            argv.extend(
                ["--format", "json", "--output-file", "/work/.pg-osv.json"].map(String::from),
            );
            let out = ctx.run("osv-scanner", root, argv, BTreeMap::new()).await?;
            // 0 = clean, 1 = vulnerabilities, 128 = no packages: all are valid runs.
            if !matches!(out.exit_code, Some(0 | 1 | 128)) {
                result.tools.push(ToolRun {
                    tool: "osv-scanner".into(),
                    version: None,
                    ok: false,
                    note: Some(format!("exit {:?}", out.exit_code)),
                });
            }
            sets.push(
                read(root, ".pg-osv.json")
                    .map(|t| parsers::osv(&t))
                    .transpose()
                    .map_err(SecurityError::Parse)?
                    .unwrap_or_default(),
            );
        }
        result.findings.extend(parsers::osv_new(&sets[0], &sets[1]));
        result.tools.push(ToolRun {
            tool: "osv-scanner".into(),
            version: ctx.version("osv-scanner", input.head).await,
            ok: true,
            note: None,
        });
    }
    if input.changed.iter().any(|f| file_name(f) == "Cargo.lock")
        && cfg.images.contains_key("cargo-audit")
    {
        let mut sets = Vec::new();
        for root in [input.base, input.head] {
            let out = ctx
                .run(
                    "cargo-audit",
                    root,
                    ["cargo", "audit", "--json", "--file", "/work/Cargo.lock"]
                        .map(String::from)
                        .to_vec(),
                    BTreeMap::new(),
                )
                .await?;
            sets.push(parsers::cargo_audit(&out.stdout).unwrap_or_default());
        }
        let known: Vec<String> = sets[0].iter().map(|f| f.id.clone()).collect();
        result
            .findings
            .extend(sets[1].iter().filter(|f| !known.contains(&f.id)).cloned());
        result.tools.push(ToolRun {
            tool: "cargo-audit".into(),
            version: ctx.version("cargo-audit", input.head).await,
            ok: true,
            note: None,
        });
    }
    Ok(result)
}

/// Fresh checkouts of base and head for scanning.
pub async fn checkouts(
    repo: &Path,
    base: &str,
    head: &str,
    into: &Path,
) -> Result<(PathBuf, PathBuf, String), SecurityError> {
    let git = |args: Vec<String>| async move {
        let out = tokio::process::Command::new("git")
            .args(["-c", "core.hooksPath=/dev/null"])
            .args(&args)
            .output()
            .await?;
        if !out.status.success() {
            return Err(SecurityError::Config(format!(
                "git {}: {}",
                args.join(" "),
                String::from_utf8_lossy(&out.stderr).trim()
            )));
        }
        Ok::<_, SecurityError>(String::from_utf8_lossy(&out.stdout).trim().to_owned())
    };
    let repo_s = repo.to_string_lossy().to_string();
    let merge_base = git(vec![
        "-C".into(),
        repo_s.clone(),
        "merge-base".into(),
        base.into(),
        head.into(),
    ])
    .await?;
    let head_dir = into.join("head");
    let base_dir = into.join("base");
    git(vec![
        "clone".into(),
        "--quiet".into(),
        "--no-hardlinks".into(),
        "--single-branch".into(),
        "--branch".into(),
        head.into(),
        "--".into(),
        repo_s.clone(),
        head_dir.to_string_lossy().into(),
    ])
    .await?;
    git(vec![
        "clone".into(),
        "--quiet".into(),
        "--no-hardlinks".into(),
        "--single-branch".into(),
        "--branch".into(),
        base.into(),
        "--".into(),
        repo_s,
        base_dir.to_string_lossy().into(),
    ])
    .await?;
    Ok((base_dir, head_dir, merge_base))
}

#[cfg(test)]
mod tests {
    #[test]
    fn only_lines_the_change_added_count() {
        let base = "a = 1\nb = 2\nc = 3\n";
        let head = "a = 1\nx = query(f'SELECT {y}')\nb = 2\nc = 3\nb = 2\n";
        let added: Vec<u32> = super::added_lines(base, head).into_iter().collect();
        assert_eq!(
            added,
            vec![2, 5],
            "a second copy of an existing line counts as new"
        );
    }
}
