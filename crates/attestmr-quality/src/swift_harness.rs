//! Swift for the refactor check and performance timing: public top-level
//! functions and public static functions of a Swift package's library
//! products. A harness package next to each tree depends on it by path and
//! calls the function with every input written as Swift literals.

use std::collections::BTreeSet;
use std::path::Path;
use std::sync::LazyLock;

use regex::Regex;
use serde_json::Value;

use crate::equivalence::{compare, inputs, FunctionResult, Gen, Verdict};

static FUNC: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(r"(?m)^([ \t]*)((?:(?:public|static|@inlinable|@discardableResult)\s+)*)func\s+([a-z_]\w*)\s*(<[^>]*>)?\s*\(").ok()
});
static TYPE_DECL: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(r"(?m)^\s*public\s+(?:final\s+)?(?:enum|struct|class)\s+([A-Z]\w*)").ok()
});
static LIBRARY: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(r#"\.library\(\s*name:\s*"([^"]+)"[^)]*targets:\s*\[([^\]]*)\]"#).ok()
});

pub fn gen_for(ty: &str) -> Option<Gen> {
    let t = ty.trim();
    if let Some(inner) = t.strip_suffix('?') {
        return gen_for(inner).map(|g| Gen::Optional(Box::new(g)));
    }
    if let Some(inner) = t.strip_prefix('[').and_then(|r| r.strip_suffix(']')) {
        return match inner.split_once(':') {
            Some((k, v)) if k.trim() == "String" => gen_for(v).map(|g| Gen::Dict(Box::new(g))),
            Some(_) => None,
            None => gen_for(inner).map(|g| Gen::List(Box::new(g))),
        };
    }
    match t {
        "Int" | "Int64" | "Int32" => Some(Gen::Int),
        "Double" | "Float" => Some(Gen::Float),
        "Bool" => Some(Gen::Bool),
        "String" => Some(Gen::Str),
        _ => None,
    }
}

pub fn literal(ty: &str, v: &Value) -> String {
    let t = ty.trim();
    if v.is_null() {
        return "nil".into();
    }
    if let Some(inner) = t.strip_suffix('?') {
        return literal(inner, v);
    }
    if let Some(inner) = t.strip_prefix('[').and_then(|r| r.strip_suffix(']')) {
        if let Some((_, val)) = inner.split_once(':') {
            let pairs: Vec<String> = v
                .as_object()
                .into_iter()
                .flatten()
                .map(|(k, x)| format!("{}: {}", string(k), literal(val, x)))
                .collect();
            return if pairs.is_empty() {
                format!("{t}()")
            } else {
                format!("[{}] as {t}", pairs.join(", "))
            };
        }
        let items: Vec<String> = v
            .as_array()
            .into_iter()
            .flatten()
            .map(|x| literal(inner, x))
            .collect();
        return format!("[{}] as {t}", items.join(", "));
    }
    match t {
        "Double" | "Float" => {
            let f = v.as_f64().unwrap_or(0.0);
            if f.fract() == 0.0 {
                format!("{f:.1}")
            } else {
                format!("{f}")
            }
        }
        "Bool" => v.as_bool().unwrap_or(false).to_string(),
        "String" => string(v.as_str().unwrap_or("")),
        _ => v.as_i64().unwrap_or(0).to_string(),
    }
}

fn string(s: &str) -> String {
    let mut out = String::from("\"");
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            c if c.is_ascii() && !c.is_control() => out.push(c),
            c => out.push_str(&format!("\\u{{{:x}}}", c as u32)),
        }
    }
    out.push('"');
    out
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
pub struct SwiftFn {
    /// `Type.name` or `name`.
    pub callable: String,
    pub start: u32,
    pub end: u32,
    /// (argument label or None for `_`, type, generator).
    pub params: Option<Vec<(Option<String>, String, Gen)>>,
    pub returns_void: bool,
}

pub fn functions(src: &str) -> Vec<SwiftFn> {
    let Some(re) = FUNC.as_ref() else {
        return Vec::new();
    };
    let line_of = |pos: usize| src[..pos].matches('\n').count() as u32 + 1;
    let mut out = Vec::new();
    for c in re.captures_iter(src) {
        let (Some(all), Some(name)) = (c.get(0), c.get(3)) else {
            continue;
        };
        let indent = &c[1];
        let mods = &c[2];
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
        let rest = &src[close + 1..];
        let Some(open_at) = rest.find('{') else {
            continue;
        };
        let between = rest[..open_at].trim();
        let start = line_of(all.start());
        let open = close + 1 + open_at;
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
        let owner = (!indent.is_empty())
            .then(|| {
                TYPE_DECL
                    .as_ref()
                    .and_then(|r| r.captures_iter(&src[..all.start()]).last())
                    .map(|k| k[1].to_owned())
            })
            .flatten();
        let public = mods.contains("public");
        let callable_from_outside =
            public && (indent.is_empty() || (mods.contains("static") && owner.is_some()));
        // Throwing, async and generic functions need more than a plain call.
        let plain = !between.contains("throws") && !between.contains("async") && c.get(4).is_none();
        let params = (callable_from_outside && plain)
            .then(|| {
                split_top(&src[all.end()..close])
                    .into_iter()
                    .filter(|p| !p.is_empty())
                    .map(|p| {
                        let (names, ty) = p.split_once(':')?;
                        let ty = ty.split('=').next().unwrap_or("").trim();
                        if ty.starts_with("inout") || ty.contains("...") {
                            return None;
                        }
                        let mut words = names.split_whitespace();
                        let label = words.next()?;
                        let label = if label == "_" {
                            None
                        } else {
                            Some(label.to_owned())
                        };
                        gen_for(ty).map(|g| (label, ty.to_owned(), g))
                    })
                    .collect::<Option<Vec<_>>>()
            })
            .flatten();
        let returns_void =
            !between.contains("->") || between.contains("-> Void") || between.contains("-> ()");
        let callable = match &owner {
            Some(o) if mods.contains("static") => format!("{o}.{}", name.as_str()),
            _ => name.as_str().to_owned(),
        };
        out.push(SwiftFn {
            callable,
            start,
            end: end.max(start),
            params,
            returns_void,
        });
    }
    out
}

pub fn main_swift(
    module: &str,
    f: &SwiftFn,
    params: &[(Option<String>, String, Gen)],
    ins: &[Value],
) -> String {
    let mut calls = String::new();
    for input in ins {
        let args: Vec<String> = params
            .iter()
            .zip(input.as_array().into_iter().flatten())
            .map(|((label, ty, _), v)| match label {
                Some(l) => format!("{l}: {}", literal(ty, v)),
                None => literal(ty, v),
            })
            .collect();
        let call = format!("{module}.{}({})", f.callable, args.join(", "));
        let body = if f.returns_void {
            format!("{call}; return \"()\"")
        } else {
            format!("return show({call})")
        };
        calls.push_str(&format!("calls.append({{ {body} }})\n"));
    }
    format!(
        r#"import Foundation
import {module}

func show(_ v: Any) -> String {{
    let m = Mirror(reflecting: v)
    if m.displayStyle == .optional {{
        if let c = m.children.first {{ return show(c.value) }}
        return "nil"
    }}
    if m.displayStyle == .dictionary {{
        let pairs = m.children.map {{ c -> String in
            let kv = Array(Mirror(reflecting: c.value).children)
            return "\(show(kv[0].value)): \(show(kv[1].value))"
        }}.sorted()
        return "[" + pairs.joined(separator: ", ") + "]"
    }}
    if m.displayStyle == .collection {{
        return "[" + m.children.map {{ show($0.value) }}.joined(separator: ", ") + "]"
    }}
    return "\(type(of: v)):\(v)"
}}

func json(_ s: String) -> String {{
    var b = "\""
    for u in s.unicodeScalars {{
        if u == "\"" || u == "\\" {{ b += "\\" + String(u) }}
        else if u.value < 0x20 || u.value > 0x7e {{ b += String(format: "\\u%04x", u.value > 0xffff ? 0xfffd : u.value) }}
        else {{ b += String(u) }}
    }}
    return b + "\""
}}

var calls: [() -> String] = []
{calls}
let args = CommandLine.arguments
if args[1] == "equiv" {{
    let parts = calls.map {{ c in "[{{\"ok\":" + json(c()) + "}},{{\"ok\":" + json(c()) + "}}]" }}
    try! ("[" + parts.joined(separator: ",") + "]").write(toFile: args[2], atomically: true, encoding: .utf8)
    exit(0)
}}
func once() {{ for c in calls {{ _ = c() }} }}
let clock = ContinuousClock()
let warm = clock.now
while clock.now - warm < .milliseconds(300) {{ once() }}
var n = 0
let start = clock.now
while clock.now - start < .milliseconds(200) {{ once(); n += 1 }}
let elapsed = clock.now - start
let ms = (Double(elapsed.components.seconds) * 1000 + Double(elapsed.components.attoseconds) / 1e15) / Double(n)
let line = "\(ms)\n"
if let h = FileHandle(forWritingAtPath: args[2]) {{
    h.seekToEndOfFile(); h.write(line.data(using: .utf8)!); h.closeFile()
}} else {{
    try! line.write(toFile: args[2], atomically: true, encoding: .utf8)
}}
"#
    )
}

#[derive(Debug, Clone)]
pub struct SwiftTarget {
    pub file: String,
    pub f: SwiftFn,
    /// Library product and module (target) holding the file.
    pub at: Option<(String, String)>,
}

/// The library product exporting the target that holds `file`
/// (`Sources/<Target>/...`).
fn product_of(root: &Path, file: &str) -> Option<(String, String)> {
    let target = file.strip_prefix("Sources/")?.split('/').next()?.to_owned();
    let manifest = std::fs::read_to_string(root.join("Package.swift")).ok()?;
    LIBRARY.as_ref()?.captures_iter(&manifest).find_map(|c| {
        c[2].contains(&format!("\"{target}\""))
            .then(|| (c[1].to_owned(), target.clone()))
    })
}

pub fn targets(changed: &attestmr_analysis::diff::ChangedLines, root: &Path) -> Vec<SwiftTarget> {
    let mut out = Vec::new();
    for (file, lines) in &changed.touched() {
        if !file.ends_with(".swift") || !file.starts_with("Sources/") {
            continue;
        }
        let (Ok(a), Ok(b)) = (
            std::fs::read_to_string(root.join("after").join(file)),
            std::fs::read_to_string(root.join("before").join(file)),
        ) else {
            continue;
        };
        let old: BTreeSet<String> = functions(&b).into_iter().map(|f| f.callable).collect();
        let at = product_of(&root.join("after"), file);
        for f in functions(&a) {
            if old.contains(&f.callable) && lines.iter().any(|l| (f.start..=f.end).contains(l)) {
                out.push(SwiftTarget {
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
    attestmr_sandbox::SandboxSpec {
        image: config
            .images
            .get(&Language::Swift)
            .cloned()
            .unwrap_or_default(),
        command: vec!["sh".into(), "-c".into(), cmd],
        workdir: root.to_path_buf(),
        env: attestmr_core::languages::sandbox_env(&[Language::Swift]),
        network,
        limits: attestmr_sandbox::Limits::from_config(config),
        output_limit: config.output_limit_bytes,
        mounts: vec![],
        docker: None,
    }
}

fn write_package(
    root: &Path,
    t: &SwiftTarget,
    params: &[(Option<String>, String, Gen)],
    ins: &[Value],
) -> std::io::Result<bool> {
    let Some((product, module)) = &t.at else {
        return Ok(false);
    };
    for side in ["before", "after"] {
        let dir = root.join(format!(".pg-swift-{side}"));
        let _ = std::fs::remove_dir_all(dir.join("Sources"));
        std::fs::create_dir_all(dir.join("Sources/AttestmrHarness"))?;
        // A path dependency's identity is the last path component.
        std::fs::write(
            dir.join("Package.swift"),
            format!(
                "// swift-tools-version:5.9\nimport PackageDescription\nlet package = Package(\n    name: \"AttestmrHarness\",\n    platforms: [.macOS(.v13)],\n    dependencies: [.package(path: \"/work/{side}\")],\n    targets: [.executableTarget(name: \"AttestmrHarness\", dependencies: [.product(name: \"{product}\", package: \"{side}\")])]\n)\n"
            ),
        )?;
        std::fs::write(
            dir.join("Sources/AttestmrHarness/main.swift"),
            main_swift(module, &t.f, params, ins),
        )?;
    }
    Ok(true)
}

async fn build(
    root: &Path,
    sandbox: &dyn attestmr_sandbox::Sandbox,
    config: &attestmr_core::config::SandboxConfig,
) -> Result<bool, crate::QualityError> {
    let resolve = "(cd /work/.pg-swift-before && swift package resolve -q) && (cd /work/.pg-swift-after && swift package resolve -q)";
    sandbox
        .run(&spec(
            root,
            resolve.into(),
            attestmr_sandbox::Network::Registries(config.registries.clone()),
            config,
        ))
        .await?;
    let b = "(cd /work/.pg-swift-before && swift build -q -c release --disable-automatic-resolution) && (cd /work/.pg-swift-after && swift build -q -c release --disable-automatic-resolution)";
    Ok(sandbox
        .run(&spec(
            root,
            b.into(),
            attestmr_sandbox::Network::Off,
            config,
        ))
        .await?
        .success())
}

fn run(side: &str, mode: &str, out: &str) -> String {
    format!("/work/.pg-swift-{side}/.build/release/AttestmrHarness {mode} /work/{out}")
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
    let mut results = Vec::new();
    for t in targets(changed, root) {
        let (Some(params), true) = (t.f.params.clone(), t.at.is_some()) else {
            results.push(FunctionResult {
                file: t.file,
                function: t.f.callable,
                verdict: Verdict::Skipped {
                    reason: "not public in a library product, throwing, async or generic, or a parameter type with no input generator".into(),
                },
            });
            continue;
        };
        let gens: Vec<Gen> = params.iter().map(|(_, _, g)| g.clone()).collect();
        let ins = inputs(&gens, count, seed(&t.f.callable));
        write_package(root, &t, &params, &ins)?;
        if !build(root, sandbox, config).await? {
            results.push(FunctionResult {
                file: t.file,
                function: t.f.callable,
                verdict: Verdict::Skipped {
                    reason: "the harness package did not build".into(),
                },
            });
            continue;
        }
        let mut outputs: Vec<Vec<Vec<Value>>> = Vec::new();
        for side in ["before", "after"] {
            let out = format!(".pg-equiv-{side}.json");
            let _ = std::fs::remove_file(root.join(&out));
            sandbox
                .run(&spec(
                    root,
                    run(side, "equiv", &out),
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
                reason: "the harness did not run against the old code".into(),
            }
        } else {
            compare(&ins, &outputs[0], &outputs[1])
        };
        results.push(FunctionResult {
            file: t.file,
            function: t.f.callable,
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
    let mut out = Vec::new();
    for t in targets(changed, root)
        .into_iter()
        .filter(|t| hot(&t.file) && t.f.params.is_some() && t.at.is_some())
    {
        let Some(params) = t.f.params.clone() else {
            continue;
        };
        let gens: Vec<Gen> = params.iter().map(|(_, _, g)| g.clone()).collect();
        write_package(root, &t, &params, &inputs(&gens, 50, 1))?;
        if !build(root, sandbox, config).await? {
            continue;
        }
        let mut s = String::from("set -e\nrm -f /work/.pg-before.times /work/.pg-after.times\n");
        for _ in 0..crate::perf::ROUNDS {
            for side in ["before", "after"] {
                s.push_str(&run(side, "perf", &format!(".pg-{side}.times")));
                s.push('\n');
            }
        }
        sandbox
            .run(&spec(root, s, attestmr_sandbox::Network::Off, config))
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
            out.push(crate::perf::judge(&t.file, &t.f.callable, &b, &a));
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const SRC: &str = "import Foundation\n\npublic func total(_ items: [Int], fee: Int?) -> Int {\n    items.reduce(0, +) + (fee ?? 0)\n}\n\nfunc internalOnly(_ x: Int) -> Int { x }\n\npublic enum Pricing {\n    public static func convert(amount: Double, rates: [String: Double]) -> Double {\n        amount * (rates[\"eur\"] ?? 1)\n    }\n\n    public static func load(_ path: String) throws -> String { path }\n}\n";

    #[test]
    fn public_functions_with_labels() {
        let f = functions(SRC);
        let names: Vec<&str> = f.iter().map(|x| x.callable.as_str()).collect();
        assert_eq!(
            names,
            ["total", "internalOnly", "Pricing.convert", "Pricing.load"]
        );
        assert_eq!((f[0].start, f[0].end), (3, 5));
        let p = f[0].params.as_ref().unwrap();
        assert_eq!(
            (p[0].0.clone(), p[1].0.clone()),
            (None, Some("fee".to_owned()))
        );
        assert!(f[1].params.is_none(), "internal");
        assert!(f[2].params.is_some());
        assert!(f[3].params.is_none(), "throws");
        let m = main_swift("Shop", &f[0], p, &[json!([[1, 2], null])]);
        assert!(
            m.contains("calls.append({ return show(Shop.total([1, 2] as [Int], fee: nil)) })"),
            "{m}"
        );
        assert_eq!(
            literal("[String: Double]", &json!({})),
            "[String: Double]()"
        );
    }
}
