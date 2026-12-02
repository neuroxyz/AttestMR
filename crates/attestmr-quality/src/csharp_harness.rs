//! C# for the refactor check and performance timing: public static methods.
//! A console project generated next to each tree references the method's
//! own .csproj, writes every input as C# literals, and is built with the
//! project's target framework.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use regex::Regex;
use serde_json::Value;

use crate::equivalence::{compare, inputs, FunctionResult, Gen, Verdict};

static METHOD: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(
        r"(?m)^[ \t]+((?:(?:public|internal|protected|private|static|async|override|virtual|sealed|unsafe|extern|new)\s+)+)([\w.<>\[\], ?]+?)\s+([A-Z]\w*)\s*(<[^>]+>)?\s*\(",
    )
    .ok()
});
static NAMESPACE: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"(?m)^\s*namespace\s+([\w.]+)").ok());
static CLASS: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(r"(?m)^\s*(?:(?:public|internal|static|sealed|abstract|partial)\s+)*(?:class|record|struct)\s+([A-Z]\w*)").ok()
});
static TFM: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"<TargetFrameworks?>\s*([^<;]+)").ok());

pub fn gen_for(ty: &str) -> Option<Gen> {
    let t = ty.trim().trim_start_matches("System.Collections.Generic.");
    if let Some(inner) = t.strip_suffix('?') {
        return gen_for(inner).map(|g| Gen::Optional(Box::new(g)));
    }
    if let Some(inner) = t.strip_suffix("[]") {
        return gen_for(inner).map(|g| Gen::List(Box::new(g)));
    }
    let generic = |open: &str| t.strip_prefix(open).and_then(|r| r.strip_suffix('>'));
    for open in [
        "List<",
        "IList<",
        "IReadOnlyList<",
        "IEnumerable<",
        "ICollection<",
        "IReadOnlyCollection<",
    ] {
        if let Some(inner) = generic(open) {
            return gen_for(inner).map(|g| Gen::List(Box::new(g)));
        }
    }
    for open in ["Dictionary<", "IDictionary<", "IReadOnlyDictionary<"] {
        if let Some(inner) = generic(open) {
            let (k, v) = inner.split_once(',')?;
            return (k.trim() == "string")
                .then(|| gen_for(v))
                .flatten()
                .map(|g| Gen::Dict(Box::new(g)));
        }
    }
    match t {
        "int" | "long" | "Int32" | "Int64" => Some(Gen::Int),
        "double" | "decimal" | "Double" | "Decimal" => Some(Gen::Float),
        "bool" | "Boolean" => Some(Gen::Bool),
        "string" | "String" => Some(Gen::Str),
        _ => None,
    }
}

/// `value` as a C# expression of type `ty`.
pub fn literal(ty: &str, value: &Value) -> String {
    let t = ty.trim().trim_start_matches("System.Collections.Generic.");
    if value.is_null() {
        return format!("({t})null");
    }
    if let Some(inner) = t.strip_suffix('?') {
        return literal(inner, value);
    }
    let items = |inner: &str| -> String {
        value
            .as_array()
            .into_iter()
            .flatten()
            .map(|v| literal(inner, v))
            .collect::<Vec<_>>()
            .join(", ")
    };
    if let Some(inner) = t.strip_suffix("[]") {
        return format!("new {inner}[] {{ {} }}", items(inner));
    }
    let generic = |open: &str| t.strip_prefix(open).and_then(|r| r.strip_suffix('>'));
    for open in [
        "List<",
        "IList<",
        "IReadOnlyList<",
        "IEnumerable<",
        "ICollection<",
        "IReadOnlyCollection<",
    ] {
        if let Some(inner) = generic(open) {
            return format!("new List<{inner}> {{ {} }}", items(inner));
        }
    }
    for open in ["Dictionary<", "IDictionary<", "IReadOnlyDictionary<"] {
        if let Some(inner) = generic(open) {
            let v_ty = inner.split_once(',').map(|(_, v)| v.trim()).unwrap_or("");
            let pairs: Vec<String> = value
                .as_object()
                .into_iter()
                .flatten()
                .map(|(k, v)| format!("{{ {}, {} }}", string(k), literal(v_ty, v)))
                .collect();
            return format!("new Dictionary<string, {v_ty}> {{ {} }}", pairs.join(", "));
        }
    }
    match t {
        "long" | "Int64" => format!("{}L", value.as_i64().unwrap_or(0)),
        "int" | "Int32" => value.as_i64().unwrap_or(0).to_string(),
        "double" | "Double" | "decimal" | "Decimal" => {
            let f = value.as_f64().unwrap_or(0.0);
            let n = if f.fract() == 0.0 {
                format!("{f:.1}")
            } else {
                format!("{f}")
            };
            if t.eq_ignore_ascii_case("decimal") {
                format!("{n}m")
            } else {
                n
            }
        }
        "bool" | "Boolean" => value.as_bool().unwrap_or(false).to_string(),
        _ => string(value.as_str().unwrap_or("")),
    }
}

fn string(s: &str) -> String {
    let mut out = String::from("\"");
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            c if c.is_ascii() && !c.is_control() => out.push(c),
            c => out.push_str(&format!("\\u{:04x}", c as u32)),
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
pub struct CsFn {
    pub namespace: String,
    pub class: String,
    pub name: String,
    pub start: u32,
    pub end: u32,
    pub params: Option<Vec<(String, Gen)>>,
    pub returns_void: bool,
}

pub fn methods(src: &str) -> Vec<CsFn> {
    let Some(re) = METHOD.as_ref() else {
        return Vec::new();
    };
    let namespace = NAMESPACE
        .as_ref()
        .and_then(|r| r.captures(src))
        .map(|c| c[1].to_owned())
        .unwrap_or_default();
    let line_of = |pos: usize| src[..pos].matches('\n').count() as u32 + 1;
    let mut out: Vec<CsFn> = Vec::new();
    for c in re.captures_iter(src) {
        let (Some(all), Some(name)) = (c.get(0), c.get(3)) else {
            continue;
        };
        let mods = c[1].to_owned();
        let ret = c[2].trim().to_owned();
        let Some(class) = CLASS
            .as_ref()
            .and_then(|r| r.captures_iter(&src[..all.start()]).last())
            .map(|k| k[1].to_owned())
        else {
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
        let rest = &src[close + 1..];
        let Some(body_at) = rest.find(['{', ';', '=']) else {
            continue;
        };
        if rest.as_bytes()[body_at] == b';' {
            continue; // abstract, extern or interface
        }
        let start = line_of(all.start());
        let end = if rest.as_bytes()[body_at] == b'{' {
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
        } else {
            // `=> expr;`
            let from = close + 1 + body_at;
            line_of(src[from..].find(';').map(|i| from + i).unwrap_or(src.len()))
        };
        let callable = mods.contains("public")
            && mods.contains("static")
            && !mods.contains("async")
            && c.get(4).is_none();
        let params = callable
            .then(|| {
                split_top(&src[all.end()..close])
                    .into_iter()
                    .filter(|p| !p.is_empty())
                    .map(|p| {
                        let decl = p.split('=').next().unwrap_or("").trim();
                        if decl.starts_with("this ")
                            || decl.starts_with("ref ")
                            || decl.starts_with("out ")
                            || decl.starts_with("params ")
                        {
                            return None;
                        }
                        let decl = decl.trim_start_matches("in ");
                        let (ty, _) = decl.rsplit_once(char::is_whitespace)?;
                        gen_for(ty).map(|g| (ty.trim().to_owned(), g))
                    })
                    .collect::<Option<Vec<_>>>()
            })
            .flatten();
        out.push(CsFn {
            namespace: namespace.clone(),
            class,
            name: name.as_str().to_owned(),
            start,
            end: end.max(start),
            params,
            returns_void: ret == "void",
        });
    }
    let mut seen = std::collections::BTreeMap::new();
    for m in &out {
        *seen.entry((m.class.clone(), m.name.clone())).or_insert(0) += 1;
    }
    for m in &mut out {
        if seen[&(m.class.clone(), m.name.clone())] > 1 {
            m.params = None;
        }
    }
    out
}

pub fn program(f: &CsFn, params: &[(String, Gen)], ins: &[Value]) -> String {
    let target = if f.namespace.is_empty() {
        format!("{}.{}", f.class, f.name)
    } else {
        format!("{}.{}.{}", f.namespace, f.class, f.name)
    };
    let mut calls = String::new();
    for input in ins {
        let args: Vec<String> = params
            .iter()
            .zip(input.as_array().into_iter().flatten())
            .map(|((ty, _), v)| literal(ty, v))
            .collect();
        let call = format!("global::{target}({})", args.join(", "));
        let body = if f.returns_void {
            format!("{{ {call}; return null; }}")
        } else {
            format!("(object){call}")
        };
        calls.push_str(&format!("calls.Add(() => {body});\n"));
    }
    format!(
        r#"using System.Collections;
using System.Diagnostics;
using System.Globalization;
using System.Text;

CultureInfo.DefaultThreadCurrentCulture = CultureInfo.InvariantCulture;
CultureInfo.CurrentCulture = CultureInfo.InvariantCulture;
var calls = new List<Func<object>>();
{calls}
static string Show(object v) => v switch
{{
    null => "null",
    string s => "\"" + s + "\"",
    IDictionary d => "{{" + string.Join(", ", d.Keys.Cast<object>().OrderBy(k => k.ToString()).Select(k => Show(k) + ": " + Show(d[k]))) + "}}",
    IEnumerable e => "[" + string.Join(", ", e.Cast<object>().Select(Show)) + "]",
    IFormattable f => v.GetType().Name + ":" + f.ToString(null, CultureInfo.InvariantCulture),
    _ => v.GetType().Name + ":" + v,
}};
static string Json(string s)
{{
    var b = new StringBuilder("\"");
    foreach (var c in s)
    {{
        if (c == '"' || c == '\\') b.Append('\\').Append(c);
        else if (c < 0x20 || c > 0x7e) b.Append("\\u").Append(((int)c).ToString("x4"));
        else b.Append(c);
    }}
    return b.Append('"').ToString();
}}
static string Call(Func<object> c)
{{
    try {{ return "{{\"ok\":" + Json(Show(c())) + "}}"; }}
    catch (Exception e) {{ return "{{\"err\":" + Json(e.GetType().FullName ?? "Exception") + "}}"; }}
}}
if (args[0] == "equiv")
{{
    File.WriteAllText(args[1], "[" + string.Join(",", calls.Select(c => "[" + Call(c) + "," + Call(c) + "]")) + "]");
    return;
}}
void Once() {{ foreach (var c in calls) {{ try {{ c(); }} catch {{ }} }} }}
var warm = Stopwatch.StartNew();
while (warm.ElapsedMilliseconds < 300) Once();
var n = 0;
var sw = Stopwatch.StartNew();
while (sw.ElapsedMilliseconds < 200) {{ Once(); n++; }}
File.AppendAllText(args[1], (sw.Elapsed.TotalMilliseconds / n).ToString(CultureInfo.InvariantCulture) + "\n");
"#
    )
}

#[derive(Debug, Clone)]
pub struct CsTarget {
    pub file: String,
    pub f: CsFn,
    /// The .csproj holding the file, relative to the tree.
    pub project: Option<String>,
}

/// The nearest .csproj in `file`'s directory or above.
fn project_of(root: &Path, file: &str) -> Option<String> {
    let mut dir = Path::new(file).parent();
    while let Some(d) = dir {
        if let Ok(rd) = std::fs::read_dir(root.join(d)) {
            if let Some(p) = rd
                .flatten()
                .map(|e| e.path())
                .find(|p| p.extension().is_some_and(|e| e == "csproj"))
            {
                return p
                    .strip_prefix(root)
                    .ok()
                    .map(|p| p.to_string_lossy().into_owned());
            }
        }
        dir = d.parent();
    }
    None
}

pub fn targets(changed: &attestmr_analysis::diff::ChangedLines, root: &Path) -> Vec<CsTarget> {
    let mut out = Vec::new();
    for (file, lines) in &changed.touched() {
        if !file.ends_with(".cs")
            || crate::step::is_test_path(file)
            || file.contains("Tests/")
            || file.contains(".Tests/")
        {
            continue;
        }
        let (Ok(a), Ok(b)) = (
            std::fs::read_to_string(root.join("after").join(file)),
            std::fs::read_to_string(root.join("before").join(file)),
        ) else {
            continue;
        };
        let old: BTreeSet<(String, String)> =
            methods(&b).into_iter().map(|m| (m.class, m.name)).collect();
        let project = project_of(&root.join("after"), file);
        for f in methods(&a) {
            if old.contains(&(f.class.clone(), f.name.clone()))
                && lines.iter().any(|l| (f.start..=f.end).contains(l))
            {
                out.push(CsTarget {
                    file: file.clone(),
                    f,
                    project: project.clone(),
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
            .get(&Language::Csharp)
            .cloned()
            .unwrap_or_default(),
        command: vec!["sh".into(), "-c".into(), cmd],
        workdir: root.to_path_buf(),
        env: attestmr_core::languages::sandbox_env(&[Language::Csharp]),
        network,
        limits: attestmr_sandbox::Limits::from_config(config),
        output_limit: config.output_limit_bytes,
        mounts: vec![],
        docker: None,
    }
}

/// Writes the harness project for `side` and returns its directory.
fn write_project(
    root: &Path,
    side: &str,
    t: &CsTarget,
    project: &str,
    params: &[(String, Gen)],
    ins: &[Value],
) -> std::io::Result<PathBuf> {
    let csproj = std::fs::read_to_string(root.join(side).join(project)).unwrap_or_default();
    let tfm = TFM
        .as_ref()
        .and_then(|r| r.captures(&csproj))
        .map(|c| c[1].trim().to_owned())
        .unwrap_or_else(|| "net9.0".into());
    let dir = root.join(format!(".pg-cs-{side}"));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir)?;
    std::fs::write(
        dir.join("Harness.csproj"),
        format!(
            "<Project Sdk=\"Microsoft.NET.Sdk\">\n  <PropertyGroup>\n    <OutputType>Exe</OutputType>\n    <TargetFramework>{tfm}</TargetFramework>\n    <ImplicitUsings>enable</ImplicitUsings>\n    <Nullable>disable</Nullable>\n    <TreatWarningsAsErrors>false</TreatWarningsAsErrors>\n    <NoWarn>$(NoWarn);CS8600;CS8625;CS0618</NoWarn>\n  </PropertyGroup>\n  <ItemGroup>\n    <ProjectReference Include=\"/work/{side}/{project}\" />\n  </ItemGroup>\n</Project>\n"
        ),
    )?;
    std::fs::write(dir.join("Program.cs"), program(&t.f, params, ins))?;
    Ok(dir)
}

fn seed(name: &str) -> u64 {
    name.bytes().fold(0xcbf2_9ce4_8422_2325u64, |h, b| {
        (h ^ u64::from(b)).wrapping_mul(0x100_0000_01b3)
    })
}

/// Restores (registries only), then builds both harnesses offline.
async fn build(
    root: &Path,
    sandbox: &dyn attestmr_sandbox::Sandbox,
    config: &attestmr_core::config::SandboxConfig,
) -> Result<bool, crate::QualityError> {
    let restore = "dotnet restore -v q /work/.pg-cs-before/Harness.csproj && dotnet restore -v q /work/.pg-cs-after/Harness.csproj";
    sandbox
        .run(&spec(
            root,
            restore.into(),
            attestmr_sandbox::Network::Registries(config.registries.clone()),
            config,
        ))
        .await?;
    let b = "dotnet build -v q -c Release --no-restore -o /work/.pg-cs-before/bin /work/.pg-cs-before/Harness.csproj >/dev/null && dotnet build -v q -c Release --no-restore -o /work/.pg-cs-after/bin /work/.pg-cs-after/Harness.csproj >/dev/null";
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
    format!("dotnet /work/.pg-cs-{side}/bin/Harness.dll {mode} /work/{out}")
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
        let display = format!("{}.{}", t.f.class, t.f.name);
        let (Some(params), Some(project)) = (t.f.params.clone(), t.project.clone()) else {
            results.push(FunctionResult {
                file: t.file,
                function: display,
                verdict: Verdict::Skipped { reason: "not a public static method, overloaded or generic, a parameter type with no input generator, or no .csproj".into() },
            });
            continue;
        };
        let gens: Vec<Gen> = params.iter().map(|(_, g)| g.clone()).collect();
        let ins = inputs(&gens, count, seed(&display));
        for side in ["before", "after"] {
            write_project(root, side, &t, &project, &params, &ins)?;
        }
        if !build(root, sandbox, config).await? {
            results.push(FunctionResult {
                file: t.file,
                function: display,
                verdict: Verdict::Skipped {
                    reason: "the harness project did not build".into(),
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
            function: display,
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
    for t in targets(changed, root).into_iter().filter(|t| hot(&t.file)) {
        let (Some(params), Some(project)) = (t.f.params.clone(), t.project.clone()) else {
            continue;
        };
        let gens: Vec<Gen> = params.iter().map(|(_, g)| g.clone()).collect();
        let ins = inputs(&gens, 50, 1);
        for side in ["before", "after"] {
            write_project(root, side, &t, &project, &params, &ins)?;
        }
        if !build(root, sandbox, config).await? {
            continue;
        }
        let mut script =
            String::from("set -e\nrm -f /work/.pg-before.times /work/.pg-after.times\n");
        for _ in 0..crate::perf::ROUNDS {
            for side in ["before", "after"] {
                script.push_str(&run(side, "perf", &format!(".pg-{side}.times")));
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
            out.push(crate::perf::judge(
                &t.file,
                &format!("{}.{}", t.f.class, t.f.name),
                &b,
                &a,
            ));
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const SRC: &str = r#"namespace Shop.Cart;

public static class Pricing
{
    public static long Total(List<int> items, int? fee)
    {
        long t = 0;
        foreach (var i in items) t += i;
        return t + (fee ?? 0);
    }

    public static decimal Convert(decimal amount, string to, Dictionary<string, decimal> rates) =>
        amount * (rates.TryGetValue(to, out var r) ? r : 1m);

    internal static int Hidden(int x) => x;

    public static async Task<int> Later(int x) => await Task.FromResult(x);

    public static T Pick<T>(T x) => x;
}
"#;

    #[test]
    fn public_static_methods() {
        let m = methods(SRC);
        let names: Vec<&str> = m.iter().map(|x| x.name.as_str()).collect();
        assert_eq!(names, ["Total", "Convert", "Hidden", "Later", "Pick"]);
        assert_eq!(m[0].namespace, "Shop.Cart");
        assert_eq!(m[0].class, "Pricing");
        assert_eq!((m[0].start, m[0].end), (5, 10));
        assert!(m[0].params.is_some() && m[1].params.is_some());
        assert_eq!((m[1].start, m[1].end), (12, 13));
        assert!(m[2].params.is_none() && m[3].params.is_none() && m[4].params.is_none());
    }

    #[test]
    fn literals_and_program() {
        assert_eq!(literal("int?", &json!(null)), "(int?)null");
        assert_eq!(
            literal("List<int>", &json!([1, 2])),
            "new List<int> { 1, 2 }"
        );
        assert_eq!(literal("decimal", &json!(1.5)), "1.5m");
        assert_eq!(
            literal("Dictionary<string, decimal>", &json!({"k0": 2.0})),
            "new Dictionary<string, decimal> { { \"k0\", 2.0m } }"
        );
        let m = methods(SRC);
        let p = program(&m[0], m[0].params.as_ref().unwrap(), &[json!([[1], null])]);
        assert!(p.contains("calls.Add(() => (object)global::Shop.Cart.Pricing.Total(new List<int> { 1 }, (int?)null));"), "{p}");
    }
}
