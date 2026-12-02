//! Rust for the refactor check and performance timing: public free
//! functions of a library crate, reachable through public modules. The
//! harness is an integration test in the crate's `tests/` directory with
//! every input written as Rust literals; results are compared through their
//! `Debug` output, and a panic is a result like any other.

use std::collections::BTreeSet;
use std::path::Path;
use std::sync::LazyLock;

use regex::Regex;
use serde_json::Value;

use crate::equivalence::{compare, inputs, FunctionResult, Gen, Verdict};

static FUNC: LazyLock<Option<Regex>> = LazyLock::new(|| {
    // Top level only (no indentation): methods need a value of their type.
    Regex::new(r"(?m)^pub\s+(?:const\s+)?fn\s+([a-z_]\w*)\s*(<[^>]*>)?\s*\(").ok()
});
static PUB_MOD: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"(?m)^\s*pub\s+mod\s+([a-z_]\w*)\s*;").ok());

/// A generator for a Rust parameter type.
pub fn gen_for(ty: &str) -> Option<Gen> {
    let t = ty.trim();
    if let Some(inner) = t.strip_prefix('&') {
        let inner = inner.trim_start_matches("mut ").trim();
        if let Some(e) = inner.strip_prefix('[').and_then(|r| r.strip_suffix(']')) {
            return gen_for(e).map(|g| Gen::List(Box::new(g)));
        }
        return gen_for(inner);
    }
    let generic = |open: &str| t.strip_prefix(open).and_then(|r| r.strip_suffix('>'));
    if let Some(inner) = generic("Vec<") {
        return gen_for(inner).map(|g| Gen::List(Box::new(g)));
    }
    if let Some(inner) = generic("Option<") {
        return gen_for(inner).map(|g| Gen::Optional(Box::new(g)));
    }
    for open in [
        "HashMap<",
        "BTreeMap<",
        "std::collections::HashMap<",
        "std::collections::BTreeMap<",
    ] {
        if let Some(inner) = generic(open) {
            let (k, v) = inner.split_once(',')?;
            return (k.trim() == "String")
                .then(|| gen_for(v))
                .flatten()
                .map(|g| Gen::Dict(Box::new(g)));
        }
    }
    match t {
        // Unsigned types are left out: generated inputs include negatives.
        "i32" | "i64" | "isize" | "i128" => Some(Gen::Int),
        "f64" | "f32" => Some(Gen::Float),
        "bool" => Some(Gen::Bool),
        "String" | "str" => Some(Gen::Str),
        _ => None,
    }
}

/// `value` as a Rust expression of type `ty`.
pub fn literal(ty: &str, value: &Value) -> String {
    let t = ty.trim();
    if let Some(inner) = t.strip_prefix('&') {
        let mutable = inner.starts_with("mut ");
        let inner = inner.trim_start_matches("mut ").trim();
        let r = if mutable { "&mut " } else { "&" };
        if let Some(e) = inner.strip_prefix('[').and_then(|x| x.strip_suffix(']')) {
            return format!("{r}vec![{}][..]", items(e, value));
        }
        if inner == "str" {
            return string(value);
        }
        return format!("{r}{}", literal(inner, value));
    }
    let generic = |open: &str| t.strip_prefix(open).and_then(|r| r.strip_suffix('>'));
    if let Some(inner) = generic("Vec<") {
        return format!("vec![{}]", items(inner, value));
    }
    if let Some(inner) = generic("Option<") {
        return if value.is_null() {
            "None".into()
        } else {
            format!("Some({})", literal(inner, value))
        };
    }
    for open in [
        "HashMap<",
        "BTreeMap<",
        "std::collections::HashMap<",
        "std::collections::BTreeMap<",
    ] {
        if let Some(inner) = generic(open) {
            let v_ty = inner.split_once(',').map(|(_, v)| v.trim()).unwrap_or("");
            let pairs: Vec<String> = value
                .as_object()
                .into_iter()
                .flatten()
                .map(|(k, v)| {
                    format!(
                        "({}.to_string(), {})",
                        string(&Value::String(k.clone())),
                        literal(v_ty, v)
                    )
                })
                .collect();
            let kind = if open.contains("BTree") {
                "BTreeMap"
            } else {
                "HashMap"
            };
            return format!("std::collections::{kind}::from([{}])", pairs.join(", "));
        }
    }
    match t {
        "String" => format!("{}.to_string()", string(value)),
        "f64" | "f32" => {
            let f = value.as_f64().unwrap_or(0.0);
            if f.fract() == 0.0 {
                format!("{f:.1}_{t}")
            } else {
                format!("{f}_{t}")
            }
        }
        "bool" => value.as_bool().unwrap_or(false).to_string(),
        _ => format!("{}_{t}", value.as_i64().unwrap_or(0)),
    }
}

fn items(ty: &str, value: &Value) -> String {
    value
        .as_array()
        .into_iter()
        .flatten()
        .map(|v| literal(ty, v))
        .collect::<Vec<_>>()
        .join(", ")
}

fn string(value: &Value) -> String {
    format!("{:?}", value.as_str().unwrap_or(""))
}

fn split_top(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let (mut depth, mut cur) = (0i32, String::new());
    for c in s.chars() {
        match c {
            '<' | '(' | '[' => depth += 1,
            '>' | ')' | ']' => depth -= 1,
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

#[derive(Debug, Clone, PartialEq)]
pub struct RustFn {
    pub name: String,
    pub start: u32,
    pub end: u32,
    pub params: Option<Vec<(String, Gen)>>,
}

pub fn functions(src: &str) -> Vec<RustFn> {
    let Some(re) = FUNC.as_ref() else {
        return Vec::new();
    };
    let line_of = |pos: usize| src[..pos].matches('\n').count() as u32 + 1;
    let mut out = Vec::new();
    for c in re.captures_iter(src) {
        let (Some(all), Some(name)) = (c.get(0), c.get(1)) else {
            continue;
        };
        let mut depth = 0i32;
        let mut close = None;
        for (i, ch) in src[all.end() - 1..].char_indices() {
            match ch {
                '(' => depth += 1,
                ')' => {
                    depth -= 1;
                    if depth == 0 {
                        close = Some(all.end() - 1 + i);
                        break;
                    }
                }
                _ => {}
            }
        }
        let Some(close) = close else { continue };
        let Some(open) = src[close..].find('{').map(|i| close + i) else {
            continue;
        };
        let start = line_of(all.start());
        let mut d = 0i32;
        let mut end = start;
        for (i, ch) in src[open..].char_indices() {
            match ch {
                '{' => d += 1,
                '}' => {
                    d -= 1;
                    if d == 0 {
                        end = line_of(open + i);
                        break;
                    }
                }
                _ => {}
            }
        }
        // Generic functions need type arguments we cannot pick.
        let params = c.get(2).is_none().then(|| {
            split_top(&src[all.end()..close])
                .into_iter()
                .filter(|p| !p.is_empty())
                .map(|p| {
                    let (_, ty) = p.split_once(':')?;
                    gen_for(ty).map(|g| (ty.trim().to_owned(), g))
                })
                .collect::<Option<Vec<_>>>()
        });
        out.push(RustFn {
            name: name.as_str().to_owned(),
            start,
            end: end.max(start),
            params: params.flatten(),
        });
    }
    out
}

/// The crate directory (with Cargo.toml and src/lib.rs) holding `file`,
/// the crate's name, and the public module path of `file`, if every module
/// on the way is declared `pub mod`.
pub fn locate(root: &Path, file: &str) -> Option<(String, String, String)> {
    let mut dir = Path::new(file).parent();
    while let Some(d) = dir {
        let manifest = root.join(d).join("Cargo.toml");
        if manifest.is_file() {
            break;
        }
        dir = d.parent();
    }
    let crate_dir = dir.unwrap_or(Path::new(""));
    let manifest = std::fs::read_to_string(root.join(crate_dir).join("Cargo.toml")).ok()?;
    let lib = root.join(crate_dir).join("src/lib.rs");
    if !lib.is_file() {
        return None;
    }
    let toml: toml::Value = toml::from_str(&manifest).ok()?;
    let name = toml
        .get("lib")
        .and_then(|l| l.get("name"))
        .and_then(|n| n.as_str())
        .or_else(|| toml.get("package")?.get("name")?.as_str())?
        .replace('-', "_");
    let rel = Path::new(file)
        .strip_prefix(crate_dir)
        .ok()?
        .strip_prefix("src")
        .ok()?;
    let mut parts: Vec<String> = rel
        .with_extension("")
        .iter()
        .map(|p| p.to_string_lossy().into_owned())
        .collect();
    if parts.last().is_some_and(|p| p == "mod" || p == "lib") {
        parts.pop();
    }
    // Each module must be public in its parent.
    let mut parent = lib;
    for (i, m) in parts.iter().enumerate() {
        let text = std::fs::read_to_string(&parent).ok()?;
        let public: BTreeSet<String> = PUB_MOD
            .as_ref()?
            .captures_iter(&text)
            .map(|c| c[1].to_owned())
            .collect();
        if !public.contains(m) {
            return None;
        }
        let base = root.join(crate_dir).join("src").join(parts[..=i].join("/"));
        parent = if base.with_extension("rs").is_file() {
            base.with_extension("rs")
        } else {
            base.join("mod.rs")
        };
    }
    let path = std::iter::once(name.clone())
        .chain(parts)
        .collect::<Vec<_>>()
        .join("::");
    Some((crate_dir.to_string_lossy().into_owned(), name, path))
}

/// The integration test: `equiv` writes JSON results (each input twice),
/// `perf` appends milliseconds per pass. Mode and output come from the
/// environment.
pub fn harness(path: &str, f: &RustFn, params: &[(String, Gen)], ins: &[Value]) -> String {
    let mut calls = String::new();
    for input in ins {
        let args: Vec<String> = params
            .iter()
            .zip(input.as_array().into_iter().flatten())
            .map(|((ty, _), v)| literal(ty, v))
            .collect();
        calls.push_str(&format!(
            "        Box::new(|| format!(\"{{:?}}\", {path}::{}({}))),\n",
            f.name,
            args.join(", ")
        ));
    }
    format!(
        r#"#![allow(clippy::all, unused)]
type Call = Box<dyn Fn() -> String + std::panic::RefUnwindSafe>;

fn calls() -> Vec<Call> {{
    vec![
{calls}    ]
}}

fn json(s: &str) -> String {{
    let mut b = String::from("\"");
    for c in s.chars() {{
        match c {{
            '"' | '\\' => {{ b.push('\\'); b.push(c); }}
            c if (c as u32) < 0x20 || (c as u32) > 0x7e => b.push_str(&format!("\\u{{:04x}}", c as u32)),
            c => b.push(c),
        }}
    }}
    b.push('"');
    b
}}

fn call(c: &Call) -> String {{
    match std::panic::catch_unwind(|| c()) {{
        Ok(v) => format!("{{{{\"ok\":{{}}}}}}", json(&v)),
        Err(_) => "{{\"err\":\"panic\"}}".to_owned(),
    }}
}}

#[test]
fn attestmr_harness() {{
    std::panic::set_hook(Box::new(|_| {{}}));
    let out = std::env::var("ATTESTMR_OUT").unwrap();
    let calls = calls();
    if std::env::var("ATTESTMR_MODE").as_deref() == Ok("equiv") {{
        let pairs: Vec<String> = calls.iter().map(|c| format!("[{{}},{{}}]", call(c), call(c))).collect();
        std::fs::write(out, format!("[{{}}]", pairs.join(","))).unwrap();
        return;
    }}
    let once = || {{
        for c in &calls {{
            let _ = std::panic::catch_unwind(|| std::hint::black_box(c()));
        }}
    }};
    once();
    let (mut n, start) = (0u32, std::time::Instant::now());
    while start.elapsed().as_millis() < 200 {{
        once();
        n += 1;
    }}
    use std::io::Write;
    let mut f = std::fs::OpenOptions::new().create(true).append(true).open(out).unwrap();
    writeln!(f, "{{}}", start.elapsed().as_secs_f64() * 1000.0 / f64::from(n)).unwrap();
}}
"#
    )
}

#[derive(Debug, Clone)]
pub struct RustTarget {
    pub file: String,
    pub f: RustFn,
    /// Crate directory, crate name, module path.
    pub at: Option<(String, String, String)>,
}

pub fn targets(changed: &attestmr_analysis::diff::ChangedLines, root: &Path) -> Vec<RustTarget> {
    let mut out = Vec::new();
    for (file, lines) in &changed.touched() {
        if !file.ends_with(".rs") || crate::step::is_test_path(file) || !file.contains("src/") {
            continue;
        }
        let (Ok(a), Ok(b)) = (
            std::fs::read_to_string(root.join("after").join(file)),
            std::fs::read_to_string(root.join("before").join(file)),
        ) else {
            continue;
        };
        let old: BTreeSet<String> = functions(&b).into_iter().map(|f| f.name).collect();
        let at = locate(&root.join("after"), file);
        for f in functions(&a) {
            if old.contains(&f.name) && lines.iter().any(|l| (f.start..=f.end).contains(l)) {
                out.push(RustTarget {
                    file: file.clone(),
                    f,
                    at: at.clone(),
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
    let env = attestmr_core::languages::sandbox_env(&[Language::Rust]);
    attestmr_sandbox::SandboxSpec {
        image: config
            .images
            .get(&Language::Rust)
            .cloned()
            .unwrap_or_default(),
        command: vec!["sh".into(), "-c".into(), cmd],
        workdir: root.to_path_buf(),
        env,
        network,
        limits: attestmr_sandbox::Limits::from_config(config),
        output_limit: config.output_limit_bytes,
        mounts: vec![],
        docker: None,
    }
}

/// Each tree builds into its own target directory: the two versions share a
/// crate name and version, and one directory would let the second build
/// reuse the first's artifacts.
fn run_script(side: &str, crate_dir: &str, mode: &str, out: &str) -> String {
    let dir = if crate_dir.is_empty() {
        format!("/work/{side}")
    } else {
        format!("/work/{side}/{crate_dir}")
    };
    format!(
        "(cd {dir} && CARGO_TARGET_DIR=/work/.pg-cache/target-{side} ATTESTMR_MODE={mode} ATTESTMR_OUT=/work/{out} cargo test -q --offline --release --test attestmr_harness >/dev/null 2>&1)"
    )
}

fn write_harness(
    root: &Path,
    t: &RustTarget,
    params: &[(String, Gen)],
    ins: &[Value],
) -> std::io::Result<bool> {
    let Some((crate_dir, _, path)) = &t.at else {
        return Ok(false);
    };
    for side in ["before", "after"] {
        let tests = root.join(side).join(crate_dir).join("tests");
        std::fs::create_dir_all(&tests)?;
        std::fs::write(
            tests.join("attestmr_harness.rs"),
            harness(path, &t.f, params, ins),
        )?;
    }
    Ok(true)
}

async fn fetch(
    root: &Path,
    crates: &BTreeSet<String>,
    sandbox: &dyn attestmr_sandbox::Sandbox,
    config: &attestmr_core::config::SandboxConfig,
) -> Result<(), crate::QualityError> {
    let mut cmd = Vec::new();
    for side in ["before", "after"] {
        for c in crates {
            cmd.push(format!("(cd /work/{side}/{c} && cargo fetch -q)"));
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

fn seed(name: &str) -> u64 {
    name.bytes().fold(0xcbf2_9ce4_8422_2325u64, |h, b| {
        (h ^ u64::from(b)).wrapping_mul(0x100_0000_01b3)
    })
}

pub async fn check(
    changed: &attestmr_analysis::diff::ChangedLines,
    root: &Path,
    sandbox: &dyn attestmr_sandbox::Sandbox,
    config: &attestmr_core::config::SandboxConfig,
    count: usize,
) -> Result<Vec<FunctionResult>, crate::QualityError> {
    let targets = targets(changed, root);
    let mut results = Vec::new();
    let crates: BTreeSet<String> = targets
        .iter()
        .filter_map(|t| t.at.as_ref().map(|a| a.0.clone()))
        .collect();
    if targets.is_empty() {
        return Ok(results);
    }
    fetch(root, &crates, sandbox, config).await?;
    for t in targets {
        let (Some(params), Some((crate_dir, _, _))) = (t.f.params.clone(), t.at.clone()) else {
            results.push(FunctionResult {
                file: t.file,
                function: t.f.name,
                verdict: Verdict::Skipped {
                    reason: "not reachable as a public function of a library crate, generic, or a parameter type with no input generator".into(),
                },
            });
            continue;
        };
        let gens: Vec<Gen> = params.iter().map(|(_, g)| g.clone()).collect();
        let ins = inputs(&gens, count, seed(&t.f.name));
        write_harness(root, &t, &params, &ins)?;
        let mut outputs: Vec<Vec<Vec<Value>>> = Vec::new();
        for side in ["before", "after"] {
            let out = format!(".pg-equiv-{side}.json");
            let _ = std::fs::remove_file(root.join(&out));
            sandbox
                .run(&spec(
                    root,
                    run_script(side, &crate_dir, "equiv", &out),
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
            Verdict::Skipped { reason: "the harness did not compile against the old code (for example, a result type without Debug)".into() }
        } else {
            compare(&ins, &outputs[0], &outputs[1])
        };
        results.push(FunctionResult {
            file: t.file,
            function: t.f.name,
            verdict,
        });
    }
    Ok(results)
}

pub async fn time(
    changed: &attestmr_analysis::diff::ChangedLines,
    root: &Path,
    sandbox: &dyn attestmr_sandbox::Sandbox,
    config: &attestmr_core::config::SandboxConfig,
    hot: &(dyn Fn(&str) -> bool + Sync),
) -> Result<Vec<crate::perf::PerfResult>, crate::QualityError> {
    let targets: Vec<RustTarget> = targets(changed, root)
        .into_iter()
        .filter(|t| hot(&t.file) && t.f.params.is_some() && t.at.is_some())
        .collect();
    let mut out = Vec::new();
    if targets.is_empty() {
        return Ok(out);
    }
    let crates: BTreeSet<String> = targets
        .iter()
        .filter_map(|t| t.at.as_ref().map(|a| a.0.clone()))
        .collect();
    fetch(root, &crates, sandbox, config).await?;
    for t in targets {
        let (Some(params), Some((crate_dir, _, _))) = (t.f.params.clone(), t.at.clone()) else {
            continue;
        };
        let gens: Vec<Gen> = params.iter().map(|(_, g)| g.clone()).collect();
        write_harness(root, &t, &params, &inputs(&gens, 50, 1))?;
        let mut script = String::from("rm -f /work/.pg-before.times /work/.pg-after.times\n");
        for _ in 0..crate::perf::ROUNDS {
            for side in ["before", "after"] {
                script.push_str(&run_script(
                    side,
                    &crate_dir,
                    "perf",
                    &format!(".pg-{side}.times"),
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
            out.push(crate::perf::judge(&t.file, &t.f.name, &b, &a));
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const SRC: &str = "use std::collections::HashMap;\n\npub fn total(items: &[i64], fee: Option<i64>) -> i64 {\n    items.iter().sum::<i64>() + fee.unwrap_or(0)\n}\n\npub fn rates(m: &HashMap<String, f64>, to: &str) -> f64 {\n    m.get(to).copied().unwrap_or(1.0)\n}\n\nfn private(x: i32) -> i32 { x }\n\npub fn generic<T: Clone>(x: T) -> T { x }\n\nimpl Cart {\n    pub fn add(&mut self, x: i64) {}\n}\n";

    #[test]
    fn public_free_functions() {
        let f = functions(SRC);
        let names: Vec<&str> = f.iter().map(|x| x.name.as_str()).collect();
        assert_eq!(
            names,
            ["total", "rates", "generic"],
            "private and methods are left out"
        );
        assert_eq!((f[0].start, f[0].end), (3, 5));
        assert!(f[0].params.is_some() && f[1].params.is_some());
        assert!(f[2].params.is_none(), "generic");
    }

    #[test]
    fn literals() {
        assert_eq!(
            literal("&[i64]", &json!([1, -2])),
            "&vec![1_i64, -2_i64][..]"
        );
        assert_eq!(literal("Option<i64>", &json!(null)), "None");
        assert_eq!(literal("&str", &json!("a\"b")), "\"a\\\"b\"");
        assert_eq!(literal("String", &json!("x")), "\"x\".to_string()");
        assert_eq!(literal("f64", &json!(2.0)), "2.0_f64");
        assert_eq!(
            literal("&HashMap<String, f64>", &json!({"k0": 1.5})),
            "&std::collections::HashMap::from([(\"k0\".to_string(), 1.5_f64)])"
        );
    }

    #[test]
    fn module_paths_need_public_modules() {
        let d = tempfile::tempdir().unwrap();
        let w = |p: &str, t: &str| {
            let path = d.path().join(p);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, t).unwrap();
        };
        w(
            "shop/Cargo.toml",
            "[package]\nname = \"shop-core\"\nversion = \"0.1.0\"\n",
        );
        w("shop/src/lib.rs", "pub mod cart;\nmod internal;\n");
        w("shop/src/cart/mod.rs", "pub mod price;\n");
        w("shop/src/cart/price.rs", "pub fn total() {}\n");
        w("shop/src/internal.rs", "pub fn x() {}\n");
        assert_eq!(
            locate(d.path(), "shop/src/cart/price.rs"),
            Some((
                "shop".into(),
                "shop_core".into(),
                "shop_core::cart::price".into()
            ))
        );
        assert_eq!(
            locate(d.path(), "shop/src/lib.rs").map(|l| l.2),
            Some("shop_core".into())
        );
        assert_eq!(
            locate(d.path(), "shop/src/internal.rs"),
            None,
            "private module"
        );
    }
}
