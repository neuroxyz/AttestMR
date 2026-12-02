//! Measured slowdowns: changed functions are timed on the old and the new
//! code with the same generated inputs, in alternating runs inside one
//! sandbox, and a slowdown is reported only when it is statistically clear
//! (Mann-Whitney U, p < 0.01) and large (median at least 20% slower). A
//! performance comment is then a measurement, not a guess.

use std::collections::BTreeSet;
use std::path::Path;

use attestmr_analysis::syntax::SourceLanguage;
use serde::Serialize;

use crate::equivalence::{changed_functions, inputs, python_import, Gen};

/// Alternating timing runs per version.
pub const ROUNDS: usize = 7;
pub const MAX_P: f64 = 0.01;
pub const MIN_SLOWDOWN: f64 = 0.20;

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct PerfResult {
    pub file: String,
    pub function: String,
    pub base_ms: f64,
    pub head_ms: f64,
    /// Head median over base median, minus one: 0.25 is 25% slower.
    pub change: f64,
    pub p_value: f64,
    /// Slower by at least MIN_SLOWDOWN with p below MAX_P.
    pub regression: bool,
}

/// One-sided exact Mann-Whitney U test: the probability that `slower`
/// would rank this high or higher if both samples came from one distribution.
pub fn mann_whitney_greater(fast: &[f64], slower: &[f64]) -> f64 {
    let (n1, n2) = (slower.len(), fast.len());
    if n1 == 0 || n2 == 0 {
        return 1.0;
    }
    // U counts pairs where the supposedly slower sample is larger (ties half).
    let mut u: f64 = 0.0;
    for s in slower {
        for f in fast {
            if s > f {
                u += 1.0;
            } else if (s - f).abs() < f64::EPSILON {
                u += 0.5;
            }
        }
    }
    // ways[i][j][k]: orderings of i slower and j fast values with U = k.
    // The largest value either comes from the slower sample, beating all j
    // fast values (U grows by j), or from the fast one (U unchanged).
    let max_u = n1 * n2;
    let mut ways = vec![vec![vec![0f64; max_u + 1]; n2 + 1]; n1 + 1];
    for i in 0..=n1 {
        for j in 0..=n2 {
            if i == 0 || j == 0 {
                ways[i][j][0] = 1.0;
                continue;
            }
            for k in 0..=max_u {
                let from_slower = if k >= j { ways[i - 1][j][k - j] } else { 0.0 };
                ways[i][j][k] = from_slower + ways[i][j - 1][k];
            }
        }
    }
    let total: f64 = ways[n1][n2].iter().sum();
    let at_least = u.ceil() as usize;
    let tail: f64 = ways[n1][n2].iter().skip(at_least).sum();
    (tail / total).min(1.0)
}

fn median(v: &[f64]) -> f64 {
    let mut s = v.to_vec();
    s.sort_by(f64::total_cmp);
    if s.is_empty() {
        0.0
    } else if s.len() % 2 == 1 {
        s[s.len() / 2]
    } else {
        (s[s.len() / 2 - 1] + s[s.len() / 2]) / 2.0
    }
}

pub fn judge(file: &str, function: &str, base: &[f64], head: &[f64]) -> PerfResult {
    let (b, h) = (median(base), median(head));
    let change = if b > 0.0 { h / b - 1.0 } else { 0.0 };
    let p = mann_whitney_greater(base, head);
    PerfResult {
        file: file.to_owned(),
        function: function.to_owned(),
        base_ms: b,
        head_ms: h,
        change,
        p_value: p,
        regression: p < MAX_P && change >= MIN_SLOWDOWN,
    }
}

/// Times every call over the inputs, repeated until about 200 ms pass, and
/// prints milliseconds per pass.
const PY_TIMER: &str = r#"import importlib, json, sys, time
sys.path[:0] = [sys.argv[5] + "/.pg-deps", sys.argv[5], sys.argv[5] + "/src"]
fn = getattr(importlib.import_module(sys.argv[1]), sys.argv[2])
args = json.load(open(sys.argv[3]))
def once():
    for a in args:
        try: fn(*a)
        except Exception: pass
once()
n, start = 0, time.perf_counter()
while time.perf_counter() - start < 0.2:
    once(); n += 1
print((time.perf_counter() - start) * 1000 / n)
"#;

/// The same for JavaScript and TypeScript, under Node.
const JS_TIMER: &str = r#"const fs = require("node:fs");
(async () => {
  const fn = (await import(process.argv[2]))[process.argv[3]];
  const args = JSON.parse(fs.readFileSync(process.argv[4], "utf8"));
  const once = () => { for (const a of args) { try { fn(...a); } catch {} } };
  once();
  let n = 0;
  const start = performance.now();
  while (performance.now() - start < 200) { once(); n++; }
  console.log((performance.now() - start) / n);
})();
"#;

fn script(lang: SourceLanguage, file: &str, function: &str) -> String {
    let q = |s: &str| format!("'{}'", s.replace('\'', "'\\''"));
    let mut s = String::from("set -e\n");
    for _ in 0..ROUNDS {
        for side in ["before", "after"] {
            let cmd = if lang == SourceLanguage::Python {
                format!(
                    "python /work/.pg-timer.py {} {} /work/.pg-perf-in.json /dev/null /work/{side}",
                    q(&python_import(file)),
                    q(function)
                )
            } else {
                // Node 22 runs TypeScript with erasable syntax when types are stripped.
                format!(
                    "node --experimental-strip-types --no-warnings /work/.pg-timer.cjs {} {} /work/.pg-perf-in.json",
                    q(&format!("/work/{side}/{file}")),
                    q(function)
                )
            };
            s.push_str(&format!(
                "(cd /work/{side} && {cmd}) >> /work/{side}.times\n"
            ));
        }
    }
    s
}

/// Times the changed functions (Python, JavaScript, TypeScript, Go) that
/// exist in both revisions.
pub async fn measure(
    repo: &Path,
    base: &str,
    head: &str,
    sandbox: &dyn attestmr_sandbox::Sandbox,
    config: &attestmr_core::config::SandboxConfig,
    paths: &[String],
) -> Result<Vec<PerfResult>, crate::QualityError> {
    measure_project(
        repo,
        base,
        head,
        &Default::default(),
        sandbox,
        config,
        paths,
    )
    .await
}

/// As [`measure`], with a monorepo's components timed on their own folders.
pub async fn measure_project(
    repo: &Path,
    base: &str,
    head: &str,
    project: &attestmr_core::config::ProjectConfig,
    sandbox: &dyn attestmr_sandbox::Sandbox,
    config: &attestmr_core::config::SandboxConfig,
    paths: &[String],
) -> Result<Vec<PerfResult>, crate::QualityError> {
    let changed = attestmr_analysis::diff::changed_lines(repo, base, head)
        .map_err(|e| crate::QualityError::Config(e.to_string()))?;
    let tmp = tempfile::tempdir()?;
    crate::equivalence::export_rev(repo, base, &tmp.path().join("before")).await?;
    crate::equivalence::export_rev(repo, head, &tmp.path().join("after")).await?;
    let mut out = Vec::new();
    for (folder, part) in crate::equivalence::by_component(&changed, project) {
        if folder.is_empty() {
            out.extend(measure_in(tmp.path(), &part, sandbox, config, paths).await?);
            continue;
        }
        let trees = crate::equivalence::component_trees(tmp.path(), &folder)?;
        // Hot-path globs are written against repository paths.
        let inner: Vec<String> = paths
            .iter()
            .map(|g| {
                g.strip_prefix(&format!("{folder}/"))
                    .unwrap_or(g)
                    .to_owned()
            })
            .collect();
        for mut r in measure_in(trees.path(), &part, sandbox, config, &inner).await? {
            r.file = format!("{folder}/{}", r.file);
            out.push(r);
        }
    }
    Ok(out)
}

/// Timing on trees under `root`/before and `root`/after.
async fn measure_in(
    root: &Path,
    changed: &attestmr_analysis::diff::ChangedLines,
    sandbox: &dyn attestmr_sandbox::Sandbox,
    config: &attestmr_core::config::SandboxConfig,
    paths: &[String],
) -> Result<Vec<PerfResult>, crate::QualityError> {
    use attestmr_sandbox::{Limits, Network, SandboxSpec};
    std::fs::write(root.join(".pg-timer.py"), PY_TIMER)?;
    std::fs::write(root.join(".pg-timer.cjs"), JS_TIMER)?;
    let hot = |f: &str| {
        paths.is_empty()
            || paths.iter().any(|g| {
                globset::Glob::new(g)
                    .map(|g| g.compile_matcher().is_match(f))
                    .unwrap_or(false)
            })
    };
    let mut out = crate::go_harness::time(changed, root, sandbox, config, &hot).await?;
    out.extend(crate::php_harness::time(changed, root, sandbox, config, &hot).await?);
    out.extend(crate::java_harness::time(changed, root, sandbox, config, &hot).await?);
    out.extend(crate::rust_harness::time(changed, root, sandbox, config, &hot).await?);
    out.extend(crate::csharp_harness::time(changed, root, sandbox, config, &hot).await?);
    out.extend(crate::dart_harness::time(changed, root, sandbox, config, &hot).await?);
    out.extend(crate::ruby_harness::time(changed, root, sandbox, config, &hot).await?);
    out.extend(crate::swift_harness::time(changed, root, sandbox, config, &hot).await?);
    for (file, lines) in &changed.touched() {
        let Some(lang) = attestmr_analysis::syntax::language_for_path(Path::new(file)) else {
            continue;
        };
        if lang == SourceLanguage::Rust || crate::step::is_test_path(file) || !hot(file) {
            continue;
        }
        let (Ok(after), Ok(before)) = (
            std::fs::read_to_string(root.join("after").join(file)),
            std::fs::read_to_string(root.join("before").join(file)),
        ) else {
            continue;
        };
        let before_names: BTreeSet<String> =
            attestmr_analysis::interface::definitions(lang, &before)
                .into_iter()
                .map(|(n, _, _)| n)
                .collect();
        for (function, params) in changed_functions(lang, file, &after, lines) {
            let Some(params): Option<Vec<Gen>> = params else {
                continue;
            };
            if !before_names.contains(&function) {
                continue;
            }
            std::fs::write(
                root.join(".pg-perf-in.json"),
                serde_json::to_string(&inputs(&params, 50, 1)).unwrap_or_default(),
            )?;
            for side in ["before", "after"] {
                let _ = std::fs::remove_file(root.join(format!("{side}.times")));
            }
            let spec = SandboxSpec {
                image: config
                    .images
                    .get(&if lang == SourceLanguage::Python {
                        attestmr_core::config::Language::Python
                    } else {
                        attestmr_core::config::Language::Typescript
                    })
                    .cloned()
                    .unwrap_or_default(),
                command: vec!["sh".into(), "-c".into(), script(lang, file, &function)],
                workdir: root.to_path_buf(),
                env: Default::default(),
                network: Network::Off,
                limits: Limits::from_config(config),
                output_limit: config.output_limit_bytes,
                mounts: vec![],
                docker: None,
            };
            sandbox.run(&spec).await?;
            let read = |side: &str| -> Vec<f64> {
                std::fs::read_to_string(root.join(format!("{side}.times")))
                    .unwrap_or_default()
                    .lines()
                    .filter_map(|l| l.trim().parse().ok())
                    .collect()
            };
            let (b, h) = (read("before"), read("after"));
            if b.len() == ROUNDS && h.len() == ROUNDS {
                out.push(judge(file, &function, &b, &h));
            }
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_p_values() {
        let fast = [1.0, 1.1, 1.2, 1.0, 1.05, 1.15, 1.1];
        let slow = [2.0, 2.1, 2.2, 2.05, 2.15, 2.1, 2.0];
        let p = mann_whitney_greater(&fast, &slow);
        // Complete separation of 7 and 7: 1 / C(14, 7).
        assert!((p - 1.0 / 3432.0).abs() < 1e-9, "{p}");
        assert!(mann_whitney_greater(&slow, &fast) > 0.99);
        let mixed = [1.0, 2.0, 1.0, 2.0, 1.0, 2.0, 1.5];
        assert!(mann_whitney_greater(&mixed, &mixed) > 0.3);
    }

    #[test]
    fn only_large_clear_slowdowns_count() {
        let base = [10.0, 10.2, 9.9, 10.1, 10.0, 10.3, 9.8];
        let slow: Vec<f64> = base.iter().map(|x| x * 1.5).collect();
        let slightly: Vec<f64> = base.iter().map(|x| x * 1.05).collect();
        assert!(judge("a.py", "f", &base, &slow).regression);
        assert!(
            !judge("a.py", "f", &base, &slightly).regression,
            "clear but small"
        );
        assert!(!judge("a.py", "f", &base, &base).regression);
    }
}
