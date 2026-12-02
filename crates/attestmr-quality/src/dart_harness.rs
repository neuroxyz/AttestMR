//! Dart for the refactor check and performance timing: public top-level
//! functions under `lib/` of a pure-Dart package (Flutter packages need the
//! Flutter SDK and are left out). A script in `tool/` imports the library,
//! converts the JSON inputs to the declared parameter types, and calls the
//! function on the old and the new code.

use std::collections::BTreeSet;
use std::path::Path;
use std::sync::LazyLock;

use regex::Regex;
use serde_json::Value;

use crate::equivalence::{compare, inputs, FunctionResult, Gen, Verdict};

static FUNC: LazyLock<Option<Regex>> = LazyLock::new(|| {
    // Top level only; private names start with `_`.
    Regex::new(r"(?m)^([A-Za-z][\w<>, ?]*?)\s+([a-z]\w*)\s*(<[^>]*>)?\s*\(").ok()
});

pub fn gen_for(ty: &str) -> Option<Gen> {
    let t = ty.trim();
    if let Some(inner) = t.strip_suffix('?') {
        return gen_for(inner).map(|g| Gen::Optional(Box::new(g)));
    }
    let generic = |open: &str| t.strip_prefix(open).and_then(|r| r.strip_suffix('>'));
    for open in ["List<", "Iterable<"] {
        if let Some(inner) = generic(open) {
            return gen_for(inner).map(|g| Gen::List(Box::new(g)));
        }
    }
    if let Some(inner) = generic("Map<") {
        let (k, v) = inner.split_once(',')?;
        return (k.trim() == "String")
            .then(|| gen_for(v))
            .flatten()
            .map(|g| Gen::Dict(Box::new(g)));
    }
    match t {
        "int" => Some(Gen::Int),
        "double" | "num" => Some(Gen::Float),
        "bool" => Some(Gen::Bool),
        "String" => Some(Gen::Str),
        _ => None,
    }
}

/// Dart code converting the decoded JSON `expr` to `ty`.
pub fn convert(ty: &str, expr: &str) -> String {
    let t = ty.trim();
    if let Some(inner) = t.strip_suffix('?') {
        return format!("({expr} == null ? null : {})", convert(inner, expr));
    }
    let generic = |open: &str| t.strip_prefix(open).and_then(|r| r.strip_suffix('>'));
    if let Some(inner) = generic("List<").or_else(|| generic("Iterable<")) {
        return format!(
            "({expr} as List).map((e) => {}).toList()",
            convert(inner, "e")
        );
    }
    if let Some(inner) = generic("Map<") {
        let v = inner
            .split_once(',')
            .map(|(_, v)| v.trim())
            .unwrap_or("dynamic");
        return format!(
            "({expr} as Map).map((k, v) => MapEntry(k as String, {}))",
            convert(v, "v")
        );
    }
    match t {
        "int" => format!("({expr} as num).toInt()"),
        "double" | "num" => format!("({expr} as num).toDouble()"),
        "bool" => format!("({expr} as bool)"),
        _ => format!("({expr} as String)"),
    }
}

fn split_top(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let (mut depth, mut cur) = (0i32, String::new());
    for c in s.chars() {
        match c {
            '<' | '(' | '[' | '{' => depth += 1,
            '>' | ')' | ']' | '}' => depth -= 1,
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
pub struct DartFn {
    pub name: String,
    pub start: u32,
    pub end: u32,
    pub params: Option<Vec<(String, Gen)>>,
    pub returns_void: bool,
}

pub fn functions(src: &str) -> Vec<DartFn> {
    let Some(re) = FUNC.as_ref() else {
        return Vec::new();
    };
    let line_of = |pos: usize| src[..pos].matches('\n').count() as u32 + 1;
    let mut out = Vec::new();
    for c in re.captures_iter(src) {
        let (Some(all), Some(name)) = (c.get(0), c.get(2)) else {
            continue;
        };
        let ret = c[1].trim().to_owned();
        if matches!(
            ret.as_str(),
            "import"
                | "export"
                | "part"
                | "library"
                | "return"
                | "class"
                | "typedef"
                | "extension"
                | "mixin"
                | "enum"
        ) {
            continue;
        }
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
        let Some(body_at) = rest.find(['{', ';', '=']) else {
            continue;
        };
        let start = line_of(all.start());
        let end = match rest.as_bytes()[body_at] {
            b'{' => {
                let open = close + 1 + body_at;
                let mut d = 0i32;
                let mut e = start;
                for (i, ch) in src[open..].char_indices() {
                    match ch {
                        '{' => d += 1,
                        '}' => {
                            d -= 1;
                            if d == 0 {
                                e = line_of(open + i);
                                break;
                            }
                        }
                        _ => {}
                    }
                }
                e
            }
            b'=' => {
                let from = close + 1 + body_at;
                line_of(src[from..].find(';').map(|i| from + i).unwrap_or(src.len()))
            }
            _ => continue,
        };
        // Async and generic functions, and named or optional parameters, are
        // left out: the call would need more than positional values.
        let between = rest[..body_at].trim();
        let plist = &src[all.end()..close];
        let params = (c.get(3).is_none()
            && between.is_empty()
            && !plist.contains('{')
            && !plist.contains('['))
        .then(|| {
            split_top(plist)
                .into_iter()
                .filter(|p| !p.is_empty())
                .map(|p| {
                    let decl = p.trim_start_matches("final ").trim();
                    let (ty, _) = decl.rsplit_once(char::is_whitespace)?;
                    gen_for(ty).map(|g| (ty.trim().to_owned(), g))
                })
                .collect::<Option<Vec<_>>>()
        })
        .flatten();
        out.push(DartFn {
            name: name.as_str().to_owned(),
            start,
            end: end.max(start),
            params,
            returns_void: ret == "void",
        });
    }
    out
}

pub fn script(package: &str, lib_path: &str, f: &DartFn, params: &[(String, Gen)]) -> String {
    let args: Vec<String> = params
        .iter()
        .enumerate()
        .map(|(i, (ty, _))| convert(ty, &format!("a[{i}]")))
        .collect();
    let call = format!("lib.{}({})", f.name, args.join(", "));
    let call = if f.returns_void {
        format!("{{ {call}; return null; }}")
    } else {
        format!("=> {call};")
    };
    format!(
        r#"import 'dart:convert';
import 'dart:io';
import 'package:{package}/{lib_path}' as lib;

String show(Object? v) {{
  if (v == null) return 'null';
  if (v is String) return '"$v"';
  if (v is Map) {{
    final keys = v.keys.map((k) => k.toString()).toList()..sort();
    return '{{' + keys.map((k) => '$k: ${{show(v[k])}}').join(', ') + '}}';
  }}
  if (v is Iterable) return '[' + v.map(show).join(', ') + ']';
  return '${{v.runtimeType}}:$v';
}}

Object? call(List a) {call}

void main(List<String> argv) {{
  final ins = (jsonDecode(File(argv[1]).readAsStringSync()) as List).cast<List>();
  Map<String, String> one(List a) {{
    try {{
      return {{'ok': show(call(a))}};
    }} catch (e) {{
      return {{'err': e.runtimeType.toString()}};
    }}
  }}
  if (argv[0] == 'equiv') {{
    File(argv[2]).writeAsStringSync(jsonEncode([for (final a in ins) [one(a), one(a)]]));
    return;
  }}
  void once() {{
    for (final a in ins) {{
      try {{
        call(a);
      }} catch (_) {{}}
    }}
  }}
  final warm = Stopwatch()..start();
  while (warm.elapsedMilliseconds < 300) once();
  var n = 0;
  final sw = Stopwatch()..start();
  while (sw.elapsedMilliseconds < 200) {{
    once();
    n++;
  }}
  File(argv[2]).writeAsStringSync('${{sw.elapsedMicroseconds / 1000 / n}}\n', mode: FileMode.append);
}}
"#
    )
}

#[derive(Debug, Clone)]
pub struct DartTarget {
    pub file: String,
    pub f: DartFn,
    /// Package name and path under lib/.
    pub at: Option<(String, String)>,
}

fn package_name(root: &Path) -> Option<String> {
    let text = std::fs::read_to_string(root.join("pubspec.yaml")).ok()?;
    if text.contains("sdk: flutter") {
        return None;
    }
    text.lines().find_map(|l| {
        l.strip_prefix("name:")
            .map(|n| n.trim().trim_matches(['"', '\'']).to_owned())
    })
}

pub fn targets(changed: &attestmr_analysis::diff::ChangedLines, root: &Path) -> Vec<DartTarget> {
    let mut out = Vec::new();
    let package = package_name(&root.join("after"));
    for (file, lines) in &changed.touched() {
        let Some(lib_path) = file
            .strip_prefix("lib/")
            .filter(|_| file.ends_with(".dart"))
        else {
            continue;
        };
        let (Ok(a), Ok(b)) = (
            std::fs::read_to_string(root.join("after").join(file)),
            std::fs::read_to_string(root.join("before").join(file)),
        ) else {
            continue;
        };
        let old: BTreeSet<String> = functions(&b).into_iter().map(|f| f.name).collect();
        for f in functions(&a) {
            if old.contains(&f.name) && lines.iter().any(|l| (f.start..=f.end).contains(l)) {
                out.push(DartTarget {
                    file: file.clone(),
                    f,
                    at: package.clone().map(|p| (p, lib_path.to_owned())),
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
            .get(&Language::Dart)
            .cloned()
            .unwrap_or_default(),
        command: vec!["sh".into(), "-c".into(), cmd],
        workdir: root.to_path_buf(),
        env: attestmr_core::languages::sandbox_env(&[Language::Dart]),
        network,
        limits: attestmr_sandbox::Limits::from_config(config),
        output_limit: config.output_limit_bytes,
        mounts: vec![],
        docker: None,
    }
}

async fn pub_get(
    root: &Path,
    sandbox: &dyn attestmr_sandbox::Sandbox,
    config: &attestmr_core::config::SandboxConfig,
) -> Result<(), crate::QualityError> {
    sandbox
        .run(&spec(
            root,
            "(cd /work/before && dart pub get >/dev/null) ; (cd /work/after && dart pub get >/dev/null)".into(),
            attestmr_sandbox::Network::Registries(config.registries.clone()),
            config,
        ))
        .await?;
    Ok(())
}

fn write_script(root: &Path, t: &DartTarget, params: &[(String, Gen)]) -> std::io::Result<bool> {
    let Some((package, lib_path)) = &t.at else {
        return Ok(false);
    };
    for side in ["before", "after"] {
        let tool = root.join(side).join("tool");
        std::fs::create_dir_all(&tool)?;
        std::fs::write(
            tool.join("attestmr_harness.dart"),
            script(package, lib_path, &t.f, params),
        )?;
    }
    Ok(true)
}

fn run(side: &str, mode: &str, input: &str, out: &str) -> String {
    format!("(cd /work/{side} && dart run --offline tool/attestmr_harness.dart {mode} /work/{input} /work/{out} >/dev/null 2>&1 || dart tool/attestmr_harness.dart {mode} /work/{input} /work/{out})")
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
    if targets.is_empty() {
        return Ok(results);
    }
    if targets
        .iter()
        .any(|t| t.f.params.is_some() && t.at.is_some())
    {
        pub_get(root, sandbox, config).await?;
    }
    for t in targets {
        let (Some(params), true) = (t.f.params.clone(), t.at.is_some()) else {
            results.push(FunctionResult {
                file: t.file,
                function: t.f.name,
                verdict: Verdict::Skipped {
                    reason: "a Flutter package, an async, generic or named-parameter function, or a parameter type with no input generator".into(),
                },
            });
            continue;
        };
        let gens: Vec<Gen> = params.iter().map(|(_, g)| g.clone()).collect();
        let ins = inputs(&gens, count, seed(&t.f.name));
        std::fs::write(
            root.join(".pg-equiv-in.json"),
            serde_json::to_string(&ins).unwrap_or_default(),
        )?;
        write_script(root, &t, &params)?;
        let mut outputs: Vec<Vec<Vec<Value>>> = Vec::new();
        for side in ["before", "after"] {
            let out = format!(".pg-equiv-{side}.json");
            let _ = std::fs::remove_file(root.join(&out));
            sandbox
                .run(&spec(
                    root,
                    run(side, "equiv", ".pg-equiv-in.json", &out),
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
                reason: "the function could not be imported or called on the old code".into(),
            }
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
    let targets: Vec<DartTarget> = targets(changed, root)
        .into_iter()
        .filter(|t| hot(&t.file) && t.f.params.is_some() && t.at.is_some())
        .collect();
    let mut out = Vec::new();
    if targets.is_empty() {
        return Ok(out);
    }
    pub_get(root, sandbox, config).await?;
    for t in targets {
        let Some(params) = t.f.params.clone() else {
            continue;
        };
        let gens: Vec<Gen> = params.iter().map(|(_, g)| g.clone()).collect();
        std::fs::write(
            root.join(".pg-perf-in.json"),
            serde_json::to_string(&inputs(&gens, 50, 1)).unwrap_or_default(),
        )?;
        write_script(root, &t, &params)?;
        let mut s = String::from("rm -f /work/.pg-before.times /work/.pg-after.times\n");
        for _ in 0..crate::perf::ROUNDS {
            for side in ["before", "after"] {
                s.push_str(&run(
                    side,
                    "perf",
                    ".pg-perf-in.json",
                    &format!(".pg-{side}.times"),
                ));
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
            out.push(crate::perf::judge(&t.file, &t.f.name, &b, &a));
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SRC: &str = "import 'dart:math';\n\nint total(List<int> items, int? fee) {\n  var t = fee ?? 0;\n  for (final i in items) {\n    t += i;\n  }\n  return t;\n}\n\nString label(String name) => name.toUpperCase();\n\nint _hidden(int x) => x;\n\nFuture<int> later(int x) async => x;\n\nint named(int x, {int y = 0}) => x + y;\n\nclass Cart {\n  int add(int x) => x;\n}\n";

    #[test]
    fn top_level_functions() {
        let f = functions(SRC);
        let names: Vec<&str> = f.iter().map(|x| x.name.as_str()).collect();
        assert_eq!(
            names,
            ["total", "label", "later", "named"],
            "private names and members are left out"
        );
        assert_eq!((f[0].start, f[0].end), (3, 9));
        assert!(f[0].params.is_some() && f[1].params.is_some());
        assert!(f[2].params.is_none(), "async");
        assert!(f[3].params.is_none(), "named parameters");
        let s = script("shop", "cart.dart", &f[0], f[0].params.as_ref().unwrap());
        assert!(s.contains("import 'package:shop/cart.dart' as lib;"));
        assert!(
            s.contains("toInt()));\n"),
            "an arrow body ends with a semicolon"
        );
        assert!(
            s.contains("lib.total((a[0] as List).map((e) => (e as num).toInt()).toList(), (a[1] == null ? null : (a[1] as num).toInt()))"),
            "{s}"
        );
    }
}
