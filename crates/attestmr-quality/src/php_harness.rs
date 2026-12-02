//! PHP for the refactor check and performance timing. Functions and static
//! methods are found from their declarations; inputs come from the type
//! declarations and `@param` docblocks (`int[]`, `array<string, int>`).
//! A small script includes the file (and Composer's autoloader) and calls
//! the function on the old and the new code.

use std::collections::BTreeSet;
use std::path::Path;
use std::sync::LazyLock;

use regex::Regex;
use serde_json::Value;

use crate::equivalence::{compare, inputs, FunctionResult, Gen, Verdict};

static FUNC: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(
        r"(?m)^([ \t]*)((?:(?:public|private|protected|final|abstract)\s+)*)(static\s+)?((?:(?:public|private|protected|final)\s+)*)function\s+&?([A-Za-z_]\w*)\s*\(",
    )
    .ok()
});
static CLASS: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(r"(?m)^\s*(?:(?:final|abstract|readonly)\s+)*(?:class|trait|enum)\s+([A-Za-z_]\w*)")
        .ok()
});
static NAMESPACE: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"(?m)^\s*namespace\s+([\w\\]+)\s*;").ok());
static DOC_PARAM: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"@param\s+(\S+(?:\s*,\s*\S+>)?)\s+\$(\w+)").ok());

/// A callable function: its name as `call_user_func` takes it.
#[derive(Debug, Clone, PartialEq)]
pub struct PhpFn {
    /// `name`, `Ns\name` or `Ns\Class::method`.
    pub callable: String,
    /// `name` or `Class::method`, for the report.
    pub display: String,
    pub start: u32,
    pub end: u32,
    /// One generator per parameter, when every one can be generated.
    pub params: Option<Vec<Gen>>,
}

/// A generator for a PHP type (or docblock type).
pub fn gen_for(ty: &str) -> Option<Gen> {
    let t = ty.trim().trim_start_matches('\\');
    if let Some(inner) = t.strip_prefix('?') {
        return gen_for(inner).map(|g| Gen::Optional(Box::new(g)));
    }
    if let Some((a, b)) = t.split_once('|') {
        return match (a.trim(), b.trim()) {
            ("null", other) | (other, "null") => gen_for(other).map(|g| Gen::Optional(Box::new(g))),
            _ => None,
        };
    }
    if let Some(inner) = t.strip_suffix("[]") {
        return gen_for(inner).map(|g| Gen::List(Box::new(g)));
    }
    for open in ["list<", "array<", "iterable<"] {
        if let Some(inner) = t.strip_prefix(open).and_then(|r| r.strip_suffix('>')) {
            return match inner.split_once(',') {
                Some((k, v)) if k.trim() == "string" => gen_for(v).map(|g| Gen::Dict(Box::new(g))),
                Some((k, v)) if k.trim() == "int" => gen_for(v).map(|g| Gen::List(Box::new(g))),
                Some(_) => None,
                None => gen_for(inner).map(|g| Gen::List(Box::new(g))),
            };
        }
    }
    match t {
        "int" | "integer" => Some(Gen::Int),
        "float" | "double" => Some(Gen::Float),
        "string" => Some(Gen::Str),
        "bool" | "boolean" => Some(Gen::Bool),
        _ => None,
    }
}

fn split_top(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let (mut depth, mut cur) = (0i32, String::new());
    for c in s.chars() {
        match c {
            '(' | '[' | '<' => depth += 1,
            ')' | ']' | '>' => depth -= 1,
            ',' if depth == 0 => {
                out.push(cur.trim().to_owned());
                cur.clear();
                continue;
            }
            _ => {}
        }
        cur.push(c);
    }
    if !cur.trim().is_empty() {
        out.push(cur.trim().to_owned());
    }
    out
}

/// Index just past the parenthesis that closes the one at `open`.
fn closing(src: &str, open: usize) -> Option<usize> {
    let mut depth = 0i32;
    for (i, c) in src[open..].char_indices() {
        match c {
            '(' => depth += 1,
            ')' => {
                depth -= 1;
                if depth == 0 {
                    return Some(open + i);
                }
            }
            _ => {}
        }
    }
    None
}

/// Functions and static methods, with line ranges. Instance methods are
/// listed without parameters: calling them needs an object we cannot build.
pub fn functions(src: &str) -> Vec<PhpFn> {
    let Some(re) = FUNC.as_ref() else {
        return Vec::new();
    };
    let ns = NAMESPACE
        .as_ref()
        .and_then(|r| r.captures(src))
        .map(|c| format!("{}\\", &c[1]))
        .unwrap_or_default();
    let line_of = |pos: usize| src[..pos].matches('\n').count() as u32 + 1;
    let mut out = Vec::new();
    for c in re.captures_iter(src) {
        let (Some(all), Some(name)) = (c.get(0), c.get(5)) else {
            continue;
        };
        let indented = !c[1].is_empty();
        let modifiers = format!("{}{}", &c[2], &c[4]);
        let is_static = c.get(3).is_some();
        let Some(close) = closing(src, all.end() - 1) else {
            continue;
        };
        let start = line_of(all.start());
        // The body: from the first `{` after the parameters to its match.
        let Some(open) = src[close..].find(['{', ';']).map(|i| close + i) else {
            continue;
        };
        if src.as_bytes()[open] == b';' {
            continue; // abstract or interface method
        }
        let mut depth = 0i32;
        let mut end = start;
        for (i, ch) in src[open..].char_indices() {
            match ch {
                '{' => depth += 1,
                '}' => {
                    depth -= 1;
                    if depth == 0 {
                        end = line_of(open + i);
                        break;
                    }
                }
                _ => {}
            }
        }
        let class = indented
            .then(|| {
                CLASS
                    .as_ref()
                    .and_then(|r| r.captures_iter(&src[..all.start()]).last())
                    .map(|k| k[1].to_owned())
            })
            .flatten();
        let (callable, display) = match &class {
            Some(k) => (
                format!("{ns}{k}::{}", name.as_str()),
                format!("{k}::{}", name.as_str()),
            ),
            None => (format!("{ns}{}", name.as_str()), name.as_str().to_owned()),
        };
        let callable_from_outside = class.is_none()
            || (is_static && !modifiers.contains("private") && !modifiers.contains("protected"));
        // Docblock types refine `array` parameters.
        // Only a docblock directly above the declaration belongs to it.
        let doc = src[..all.start()]
            .rfind("/**")
            .and_then(|d| {
                let end = d + src[d..all.start()].find("*/")? + 2;
                src[end..all.start()]
                    .trim()
                    .is_empty()
                    .then(|| &src[d..end])
            })
            .unwrap_or("");
        let doc_types: std::collections::BTreeMap<String, String> = DOC_PARAM
            .as_ref()
            .into_iter()
            .flat_map(|r| r.captures_iter(doc))
            .map(|d| (d[2].to_owned(), d[1].to_owned()))
            .collect();
        let params = callable_from_outside
            .then(|| {
                split_top(&src[all.end()..close])
                    .into_iter()
                    .filter(|p| !p.is_empty())
                    .map(|p| {
                        let decl = p.split('=').next().unwrap_or("").trim();
                        let mut words: Vec<&str> = decl.split_whitespace().collect();
                        let var = words
                            .pop()?
                            .trim_start_matches('&')
                            .trim_start_matches("...");
                        let var = var.strip_prefix('$')?;
                        let ty = words.last().copied().unwrap_or("");
                        match doc_types.get(var) {
                            Some(d)
                                if ty.is_empty()
                                    || ty.ends_with("array")
                                    || ty.ends_with("iterable") =>
                            {
                                gen_for(d)
                            }
                            _ if ty.is_empty() => None,
                            _ => gen_for(ty),
                        }
                    })
                    .collect::<Option<Vec<Gen>>>()
            })
            .flatten();
        out.push(PhpFn {
            callable,
            display,
            start,
            end: end.max(start),
            params,
        });
    }
    out
}

/// Calls the function: `equiv` writes each input's result twice; `perf`
/// prints milliseconds per pass over all inputs.
pub const HARNESS: &str = r#"<?php
error_reporting(E_ALL & ~E_DEPRECATED & ~E_USER_DEPRECATED);
[$_, $root, $file, $fn, $in, $out, $mode] = $argv;
if (is_file("$root/vendor/autoload.php")) { require "$root/vendor/autoload.php"; }
require_once "$root/$file";
$args = json_decode(file_get_contents($in), true);
$call = function (array $a) use ($fn) {
    try {
        return ["ok" => var_export(call_user_func_array($fn, $a), true)];
    } catch (\Throwable $e) {
        return ["err" => get_class($e)];
    }
};
if ($mode === "equiv") {
    $res = [];
    foreach ($args as $a) { $res[] = [$call($a), $call($a)]; }
    file_put_contents($out, json_encode($res));
} else {
    $once = function () use ($args, $fn) { foreach ($args as $a) { try { call_user_func_array($fn, $a); } catch (\Throwable $e) {} } };
    $once();
    $n = 0; $start = hrtime(true);
    while (hrtime(true) - $start < 200000000) { $once(); $n++; }
    file_put_contents($out, ((hrtime(true) - $start) / 1e6 / $n) . "\n", FILE_APPEND);
}
"#;

#[derive(Debug, Clone)]
pub struct PhpTarget {
    pub file: String,
    pub f: PhpFn,
}

pub fn targets(changed: &attestmr_analysis::diff::ChangedLines, root: &Path) -> Vec<PhpTarget> {
    let mut out = Vec::new();
    for (file, lines) in &changed.touched() {
        if !file.ends_with(".php") || crate::step::is_test_path(file) || file.starts_with("vendor/")
        {
            continue;
        }
        let (Ok(a), Ok(b)) = (
            std::fs::read_to_string(root.join("after").join(file)),
            std::fs::read_to_string(root.join("before").join(file)),
        ) else {
            continue;
        };
        let old: BTreeSet<String> = functions(&b).into_iter().map(|f| f.callable).collect();
        for f in functions(&a) {
            if old.contains(&f.callable) && lines.iter().any(|l| (f.start..=f.end).contains(l)) {
                out.push(PhpTarget {
                    file: file.clone(),
                    f,
                });
            }
        }
    }
    out
}

fn spec(
    root: &Path,
    cmd: String,
    network: attestmr_sandbox::Network,
    config: &attestmr_core::config::SandboxConfig,
) -> attestmr_sandbox::SandboxSpec {
    use attestmr_core::config::Language;
    attestmr_sandbox::SandboxSpec {
        image: config
            .images
            .get(&Language::Php)
            .cloned()
            .unwrap_or_default(),
        command: vec!["sh".into(), "-c".into(), cmd],
        workdir: root.to_path_buf(),
        env: attestmr_core::languages::sandbox_env(&[Language::Php]),
        network,
        limits: attestmr_sandbox::Limits::from_config(config),
        output_limit: config.output_limit_bytes,
        mounts: vec![],
    }
}

/// Composer dependencies for both trees, with registry access only.
async fn install(
    root: &Path,
    sandbox: &dyn attestmr_sandbox::Sandbox,
    config: &attestmr_core::config::SandboxConfig,
) -> Result<(), crate::QualityError> {
    let mut cmd = Vec::new();
    for side in ["before", "after"] {
        if root.join(side).join("composer.json").is_file()
            && !root.join(side).join("vendor").is_dir()
        {
            cmd.push(format!(
                "(cd /work/{side} && composer install --no-interaction --no-progress --quiet)"
            ));
        }
    }
    if !cmd.is_empty() {
        sandbox
            .run(&spec(
                root,
                cmd.join("; "),
                attestmr_sandbox::Network::Registries(config.registries.clone()),
                config,
            ))
            .await?;
    }
    Ok(())
}

fn run_cmd(side: &str, t: &PhpTarget, input: &str, out: &str, mode: &str) -> String {
    let q = |s: &str| format!("'{}'", s.replace('\'', "'\\''"));
    format!(
        "php /work/.pg-php.php /work/{side} {} {} /work/{input} /work/{out} {mode}",
        q(&t.file),
        q(&t.f.callable)
    )
}

fn seed(name: &str) -> u64 {
    name.bytes().fold(0xcbf2_9ce4_8422_2325u64, |h, b| {
        (h ^ u64::from(b)).wrapping_mul(0x100_0000_01b3)
    })
}

/// The refactor check for PHP.
pub async fn check(
    changed: &attestmr_analysis::diff::ChangedLines,
    root: &Path,
    sandbox: &dyn attestmr_sandbox::Sandbox,
    config: &attestmr_core::config::SandboxConfig,
    count: usize,
) -> Result<Vec<FunctionResult>, crate::QualityError> {
    let targets = targets(changed, root);
    let mut results = Vec::new();
    if targets.is_empty() {
        return Ok(results);
    }
    install(root, sandbox, config).await?;
    std::fs::write(root.join(".pg-php.php"), HARNESS)?;
    for t in targets {
        let Some(params) = t.f.params.clone() else {
            results.push(FunctionResult {
                file: t.file,
                function: t.f.display,
                verdict: Verdict::Skipped {
                    reason: "an untyped or object parameter, or an instance method".into(),
                },
            });
            continue;
        };
        let ins = inputs(&params, count, seed(&t.f.callable));
        std::fs::write(
            root.join(".pg-equiv-in.json"),
            serde_json::to_string(&ins).unwrap_or_default(),
        )?;
        let mut outputs: Vec<Vec<Vec<Value>>> = Vec::new();
        for side in ["before", "after"] {
            let out = format!(".pg-equiv-{side}.json");
            let _ = std::fs::remove_file(root.join(&out));
            sandbox
                .run(&spec(
                    root,
                    run_cmd(side, &t, ".pg-equiv-in.json", &out, "equiv"),
                    attestmr_sandbox::Network::Off,
                    config,
                ))
                .await?;
            outputs.push(
                std::fs::read_to_string(root.join(&out))
                    .ok()
                    .and_then(|s| serde_json::from_str(&s).ok())
                    .unwrap_or_default(),
            );
        }
        let verdict = if outputs[0].is_empty() {
            Verdict::Skipped {
                reason: "the function could not be loaded or called on the old code".into(),
            }
        } else {
            compare(&ins, &outputs[0], &outputs[1])
        };
        results.push(FunctionResult {
            file: t.file,
            function: t.f.display,
            verdict,
        });
    }
    Ok(results)
}

/// Performance timing for PHP, alternating old and new in one sandbox.
pub async fn time(
    changed: &attestmr_analysis::diff::ChangedLines,
    root: &Path,
    sandbox: &dyn attestmr_sandbox::Sandbox,
    config: &attestmr_core::config::SandboxConfig,
    hot: &(dyn Fn(&str) -> bool + Sync),
) -> Result<Vec<crate::perf::PerfResult>, crate::QualityError> {
    let targets: Vec<PhpTarget> = targets(changed, root)
        .into_iter()
        .filter(|t| hot(&t.file))
        .collect();
    let mut out = Vec::new();
    if targets.is_empty() {
        return Ok(out);
    }
    install(root, sandbox, config).await?;
    std::fs::write(root.join(".pg-php.php"), HARNESS)?;
    for t in targets {
        let Some(params) = t.f.params.clone() else {
            continue;
        };
        std::fs::write(
            root.join(".pg-perf-in.json"),
            serde_json::to_string(&inputs(&params, 50, 1)).unwrap_or_default(),
        )?;
        let mut script =
            String::from("set -e\nrm -f /work/.pg-before.times /work/.pg-after.times\n");
        for _ in 0..crate::perf::ROUNDS {
            for side in ["before", "after"] {
                script.push_str(&run_cmd(
                    side,
                    &t,
                    ".pg-perf-in.json",
                    &format!(".pg-{side}.times"),
                    "perf",
                ));
                script.push('\n');
            }
        }
        sandbox
            .run(&spec(root, script, attestmr_sandbox::Network::Off, config))
            .await?;
        let read = |side: &str| -> Vec<f64> {
            std::fs::read_to_string(root.join(format!(".pg-{side}.times")))
                .unwrap_or_default()
                .lines()
                .filter_map(|l| l.trim().parse().ok())
                .collect()
        };
        let (b, a) = (read("before"), read("after"));
        if b.len() == crate::perf::ROUNDS && a.len() == crate::perf::ROUNDS {
            out.push(crate::perf::judge(&t.file, &t.f.display, &b, &a));
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SRC: &str = r#"<?php
declare(strict_types=1);

namespace App\Billing;

/**
 * @param int[] $items
 */
function total(array $items, ?int $fee = null): int
{
    return array_sum($items) + ($fee ?? 0);
}

final class Prices
{
    /** @param array<string, float> $rates */
    public static function convert(float $amount, string $to, array $rates): float
    {
        return $amount * ($rates[$to] ?? 1.0);
    }

    public function instance(int $x): int { return $x; }

    private static function hidden(int $x): int { return $x; }

    public static function untyped($x) { return $x; }
}
"#;

    #[test]
    fn functions_and_static_methods() {
        let f = functions(SRC);
        let names: Vec<&str> = f.iter().map(|x| x.callable.as_str()).collect();
        assert_eq!(
            names,
            [
                "App\\Billing\\total",
                "App\\Billing\\Prices::convert",
                "App\\Billing\\Prices::instance",
                "App\\Billing\\Prices::hidden",
                "App\\Billing\\Prices::untyped"
            ]
        );
        assert_eq!(
            f[0].params,
            Some(vec![
                Gen::List(Box::new(Gen::Int)),
                Gen::Optional(Box::new(Gen::Int))
            ])
        );
        assert_eq!((f[0].start, f[0].end), (9, 12));
        assert_eq!(
            f[1].params,
            Some(vec![Gen::Float, Gen::Str, Gen::Dict(Box::new(Gen::Float))])
        );
        assert_eq!(f[1].display, "Prices::convert");
        assert!(f[2].params.is_none(), "instance method");
        assert!(f[3].params.is_none(), "private");
        assert!(f[4].params.is_none(), "untyped");
    }
}
