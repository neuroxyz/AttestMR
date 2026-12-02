//! Java for the refactor check and performance timing: static methods with
//! parameters of primitive, boxed, String, array, List and Map<String, _>
//! types. The project is compiled with its own build tool; a generated
//! class in the method's package calls it, with every input written out as
//! Java literals (the JDK has no JSON parser), and is compiled against the
//! project's classes and dependencies.

use std::collections::BTreeSet;
use std::path::Path;
use std::sync::LazyLock;

use regex::Regex;
use serde_json::Value;

use crate::equivalence::{compare, inputs, FunctionResult, Gen, Verdict};

static METHOD: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(
        r"(?m)^[ \t]+((?:(?:public|protected|private|static|final|synchronized)\s+)*)(?:<[^>]+>\s+)?([\w.<>\[\], ?]+?)\s+([a-z_]\w*)\s*\(",
    )
    .ok()
});
static PACKAGE: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"(?m)^\s*package\s+([\w.]+)\s*;").ok());
static PACKAGE_KT: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"(?m)^\s*package\s+([\w.]+)\s*;?\s*$").ok());
static CLASS: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(r"(?m)^\s*(?:(?:public|final|abstract)\s+)*(?:class|enum|record)\s+([A-Z]\w*)").ok()
});

/// A generator for a Java type, and the type as written.
pub fn gen_for(ty: &str) -> Option<Gen> {
    let t = ty.trim();
    if let Some(inner) = t.strip_suffix("[]") {
        return gen_for(inner).map(|g| Gen::List(Box::new(g)));
    }
    for open in ["List<", "java.util.List<", "Collection<", "Iterable<"] {
        if let Some(inner) = t.strip_prefix(open).and_then(|r| r.strip_suffix('>')) {
            return boxed(inner)
                .then(|| gen_for(inner))
                .flatten()
                .map(|g| Gen::List(Box::new(g)));
        }
    }
    for open in ["Map<", "java.util.Map<"] {
        if let Some(inner) = t.strip_prefix(open).and_then(|r| r.strip_suffix('>')) {
            let (k, v) = inner.split_once(',')?;
            return (k.trim() == "String" && boxed(v))
                .then(|| gen_for(v))
                .flatten()
                .map(|g| Gen::Dict(Box::new(g)));
        }
    }
    match t {
        "int" | "long" | "Integer" | "Long" => Some(Gen::Int),
        "double" | "Double" => Some(Gen::Float),
        "boolean" | "Boolean" => Some(Gen::Bool),
        "String" | "CharSequence" => Some(Gen::Str),
        _ => None,
    }
}

/// Collections hold objects: boxed types and String only.
fn boxed(t: &str) -> bool {
    matches!(
        t.trim(),
        "Integer" | "Long" | "Double" | "Boolean" | "String"
    ) || t.trim().starts_with("List<")
        || t.trim().starts_with("Map<")
}

/// `value` as a Java expression of type `ty`.
pub fn literal(ty: &str, value: &Value) -> String {
    let t = ty.trim();
    if value.is_null() {
        return "null".into();
    }
    if let Some(inner) = t.strip_suffix("[]") {
        let items: Vec<String> = value
            .as_array()
            .into_iter()
            .flatten()
            .map(|v| literal(inner, v))
            .collect();
        return format!("new {t}{{{}}}", items.join(", "));
    }
    let generic = |open: &str| {
        t.split_once('<')
            .filter(|(h, _)| h.ends_with(open))
            .map(|(_, r)| r.trim_end_matches('>').to_owned())
    };
    if let Some(inner) = generic("List")
        .or_else(|| generic("Collection"))
        .or_else(|| generic("Iterable"))
    {
        let items: Vec<String> = value
            .as_array()
            .into_iter()
            .flatten()
            .map(|v| literal(&inner, v))
            .collect();
        return format!(
            "new java.util.ArrayList<{inner}>(java.util.Arrays.asList({}))",
            items.join(", ")
        )
        .replace("java.util.Arrays.asList()", "java.util.List.of()");
    }
    if let Some(inner) = generic("Map") {
        let v_ty = inner
            .split_once(',')
            .map(|(_, v)| v.trim().to_owned())
            .unwrap_or_default();
        let mut s = format!("new java.util.HashMap<String, {v_ty}>()");
        let puts: Vec<String> = value
            .as_object()
            .into_iter()
            .flatten()
            .map(|(k, v)| format!("put({}, {});", string_literal(k), literal(&v_ty, v)))
            .collect();
        if !puts.is_empty() {
            s = format!(
                "new java.util.HashMap<String, {v_ty}>() {{{{ {} }}}}",
                puts.join(" ")
            );
        }
        return s;
    }
    match t {
        "long" | "Long" => format!("{}L", value.as_i64().unwrap_or(0)),
        "int" | "Integer" => value.as_i64().unwrap_or(0).to_string(),
        "double" | "Double" => {
            let f = value.as_f64().unwrap_or(0.0);
            if f.fract() == 0.0 {
                format!("{f:.1}")
            } else {
                // Display never uses an exponent, so this is a valid literal.
                format!("{f}")
            }
        }
        "boolean" | "Boolean" => value.as_bool().unwrap_or(false).to_string(),
        _ => string_literal(value.as_str().unwrap_or("")),
    }
}

fn string_literal(s: &str) -> String {
    let mut out = String::from("\"");
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            c if c.is_ascii() && !c.is_control() => out.push(c),
            c => out.push_str(&format!("\\u{:04x}", c as u32)),
        }
    }
    out.push('"');
    out
}

#[derive(Debug, Clone, PartialEq)]
pub struct JavaFn {
    pub package: String,
    pub class: String,
    pub name: String,
    pub start: u32,
    pub end: u32,
    /// Parameter types and generators, for a callable static method whose
    /// parameters can all be generated.
    pub params: Option<Vec<(String, Gen)>>,
    pub returns_void: bool,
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

/// Methods of the file's top-level class. Overloads share a name, so an
/// overloaded method is not compared (the call would be ambiguous to pick).
pub fn methods(src: &str) -> Vec<JavaFn> {
    let (Some(re), Some(class)) = (
        METHOD.as_ref(),
        CLASS
            .as_ref()
            .and_then(|r| r.captures(src))
            .map(|c| c[1].to_owned()),
    ) else {
        return Vec::new();
    };
    let package = PACKAGE
        .as_ref()
        .and_then(|r| r.captures(src))
        .map(|c| c[1].to_owned())
        .unwrap_or_default();
    let line_of = |pos: usize| src[..pos].matches('\n').count() as u32 + 1;
    let mut out: Vec<JavaFn> = Vec::new();
    for c in re.captures_iter(src) {
        let (Some(all), Some(name)) = (c.get(0), c.get(3)) else {
            continue;
        };
        let ret = c[2].trim().to_owned();
        // Statements look like declarations to the pattern: `for (...)`.
        if matches!(ret.as_str(), "return" | "new" | "else" | "throw")
            || matches!(
                name.as_str(),
                "for" | "if" | "while" | "switch" | "catch" | "synchronized" | "return"
            )
        {
            continue;
        }
        let mods = &c[1];
        // The parameters close at the matching parenthesis.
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
        let Some(open) = src[close..].find(['{', ';']).map(|i| close + i) else {
            continue;
        };
        if src.as_bytes()[open] == b';' {
            continue;
        }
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
        let params = (mods.contains("static") && !mods.contains("private"))
            .then(|| {
                split_top(&src[all.end()..close])
                    .into_iter()
                    .filter(|p| !p.is_empty())
                    .map(|p| {
                        let p = p.replace("final ", "");
                        let p: String = p
                            .split_whitespace()
                            .filter(|w| !w.starts_with('@'))
                            .collect::<Vec<_>>()
                            .join(" ");
                        let (ty, _) = p.rsplit_once(' ')?;
                        gen_for(ty).map(|g| (ty.trim().to_owned(), g))
                    })
                    .collect::<Option<Vec<_>>>()
            })
            .flatten();
        out.push(JavaFn {
            package: package.clone(),
            class: class.clone(),
            name: name.as_str().to_owned(),
            start,
            end: end.max(start),
            params,
            returns_void: ret == "void",
        });
    }
    // An overloaded name cannot be called unambiguously from generated inputs.
    let mut seen = std::collections::BTreeMap::new();
    for m in &out {
        *seen.entry(m.name.clone()).or_insert(0) += 1;
    }
    for m in &mut out {
        if seen[&m.name] > 1 {
            m.params = None;
        }
    }
    out
}

static KT_FUN: LazyLock<Option<Regex>> = LazyLock::new(|| {
    // Top level only: no indentation, so no class members.
    Regex::new(r"(?m)^((?:(?:public|internal|private|inline|suspend|tailrec)\s+)*)fun\s+(<[^>]*>\s*)?([a-z_]\w*)\s*\(").ok()
});
static JVM_NAME: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r#"@file:JvmName\("(\w+)"\)"#).ok());

/// The Java type a Kotlin parameter type compiles to.
pub fn kotlin_to_java(ty: &str) -> Option<String> {
    let t = ty.trim();
    if let Some(inner) = t.strip_suffix('?') {
        // Nullable values are boxed.
        return Some(match inner.trim() {
            "Int" => "Integer".into(),
            "Long" => "Long".into(),
            "Double" => "Double".into(),
            "Boolean" => "Boolean".into(),
            other => kotlin_to_java(other)?,
        });
    }
    let boxed = |k: &str| -> Option<String> {
        Some(match k.trim() {
            "Int" => "Integer".into(),
            "Long" => "Long".into(),
            "Double" => "Double".into(),
            "Boolean" => "Boolean".into(),
            "String" => "String".into(),
            other => {
                let inner = other
                    .strip_prefix("List<")
                    .and_then(|r| r.strip_suffix('>'))?;
                format!("List<{}>", boxed_kotlin(inner)?)
            }
        })
    };
    if let Some(inner) = t.strip_prefix("List<").and_then(|r| r.strip_suffix('>')) {
        return Some(format!("List<{}>", boxed(inner)?));
    }
    if let Some(inner) = t.strip_prefix("Map<").and_then(|r| r.strip_suffix('>')) {
        let (k, v) = inner.split_once(',')?;
        return (k.trim() == "String")
            .then(|| boxed(v).map(|v| format!("Map<String, {v}>")))
            .flatten();
    }
    Some(
        match t {
            "Int" => "int",
            "Long" => "long",
            "Double" => "double",
            "Boolean" => "boolean",
            "String" => "String",
            "IntArray" => "int[]",
            "LongArray" => "long[]",
            "DoubleArray" => "double[]",
            _ => return None,
        }
        .into(),
    )
}

fn boxed_kotlin(t: &str) -> Option<String> {
    kotlin_to_java(&format!("{}?", t.trim()))
}

/// Kotlin top-level functions, as the static methods they compile to on
/// `<File>Kt` (or the `@file:JvmName` class).
pub fn kotlin_functions(src: &str, file: &str) -> Vec<JavaFn> {
    let Some(re) = KT_FUN.as_ref() else {
        return Vec::new();
    };
    let package = PACKAGE_KT
        .as_ref()
        .and_then(|r| r.captures(src))
        .map(|c| c[1].to_owned())
        .unwrap_or_default();
    let stem = Path::new(file)
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let class = JVM_NAME
        .as_ref()
        .and_then(|r| r.captures(src))
        .map(|c| c[1].to_owned())
        .unwrap_or_else(|| {
            let mut c = stem.chars();
            c.next()
                .map(|f| f.to_uppercase().collect::<String>() + c.as_str())
                .unwrap_or_default()
                + "Kt"
        });
    let line_of = |pos: usize| src[..pos].matches('\n').count() as u32 + 1;
    let mut out = Vec::new();
    for c in re.captures_iter(src) {
        let (Some(all), Some(name)) = (c.get(0), c.get(3)) else {
            continue;
        };
        let mods = &c[1];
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
        // `: Type` before the body or `=`.
        let body_at = rest.find(['{', '=']).unwrap_or(rest.len());
        let ret = rest[..body_at]
            .trim()
            .trim_start_matches(':')
            .trim()
            .to_owned();
        let start = line_of(all.start());
        let end = if rest[body_at..].starts_with('{') {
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
            // Expression body: up to the next blank line or declaration.
            let from = close + 1 + body_at;
            let stop = src[from..]
                .find("\n\n")
                .map(|i| from + i)
                .unwrap_or(src.len());
            line_of(stop)
        };
        let callable = c.get(2).is_none()
            && !mods.contains("private")
            && !mods.contains("suspend")
            && !mods.contains("inline");
        let params = callable
            .then(|| {
                split_top(&src[all.end()..close])
                    .into_iter()
                    .filter(|p| !p.is_empty())
                    .map(|p| {
                        let decl = p.split('=').next().unwrap_or("").trim();
                        let (_, ty) = decl.split_once(':')?;
                        let java = kotlin_to_java(ty)?;
                        gen_for(java.trim_end_matches('?')).map(|g| {
                            let g = if ty.trim().ends_with('?') {
                                Gen::Optional(Box::new(g))
                            } else {
                                g
                            };
                            (java, g)
                        })
                    })
                    .collect::<Option<Vec<_>>>()
            })
            .flatten();
        out.push(JavaFn {
            package: package.clone(),
            class: class.clone(),
            name: name.as_str().to_owned(),
            start,
            end: end.max(start),
            params,
            // A block body without a declared type returns Unit; `= expr` infers one.
            returns_void: ret == "Unit" || (ret.is_empty() && rest[body_at..].starts_with('{')),
        });
    }
    out
}

/// The harness class: `equiv` writes JSON results (each input twice),
/// `perf` appends milliseconds per pass.
pub fn harness(f: &JavaFn, params: &[(String, Gen)], ins: &[Value]) -> String {
    let mut calls = String::new();
    for input in ins {
        let args: Vec<String> = params
            .iter()
            .zip(input.as_array().into_iter().flatten())
            .map(|((ty, _), v)| literal(ty, v))
            .collect();
        let call = format!("{}.{}({})", f.class, f.name, args.join(", "));
        let body = if f.returns_void {
            format!("{call}; return null;")
        } else {
            format!("return {call};")
        };
        calls.push_str(&format!("        calls.add(() -> {{ {body} }});\n"));
    }
    let package = if f.package.is_empty() {
        String::new()
    } else {
        format!("package {};\n\n", f.package)
    };
    format!(
        r#"{package}import java.util.ArrayList;
import java.util.List;
import java.util.concurrent.Callable;

public class AttestmrHarness {{
    static String show(Object v) {{
        if (v == null) return "null";
        if (v.getClass().isArray()) return java.util.Arrays.deepToString(new Object[]{{v}});
        return v.getClass().getSimpleName() + ":" + v;
    }}

    static String json(String s) {{
        StringBuilder b = new StringBuilder("\"");
        for (char c : s.toCharArray()) {{
            if (c == '"' || c == '\\') b.append('\\').append(c);
            else if (c < 0x20 || c > 0x7e) b.append(String.format("\\u%04x", (int) c));
            else b.append(c);
        }}
        return b.append('"').toString();
    }}

    static String call(Callable<Object> c) {{
        try {{
            return "{{\"ok\":" + json(show(c.call())) + "}}";
        }} catch (Throwable e) {{
            return "{{\"err\":" + json(e.getClass().getName()) + "}}";
        }}
    }}

    public static void main(String[] args) throws Exception {{
        List<Callable<Object>> calls = new ArrayList<>();
{calls}        if (args[0].equals("equiv")) {{
            StringBuilder out = new StringBuilder("[");
            for (int i = 0; i < calls.size(); i++) {{
                if (i > 0) out.append(',');
                out.append('[').append(call(calls.get(i))).append(',').append(call(calls.get(i))).append(']');
            }}
            java.nio.file.Files.writeString(java.nio.file.Path.of(args[1]), out.append(']').toString());
            return;
        }}
        Runnable once = () -> {{ for (Callable<Object> c : calls) {{ try {{ c.call(); }} catch (Throwable e) {{ }} }} }};
        // Warm the JIT before timing, as a running service would be warm.
        long warm = System.nanoTime();
        while (System.nanoTime() - warm < 300_000_000L) once.run();
        int n = 0;
        long start = System.nanoTime();
        while (System.nanoTime() - start < 200_000_000L) {{ once.run(); n++; }}
        java.nio.file.Files.writeString(java.nio.file.Path.of(args[1]), ((System.nanoTime() - start) / 1e6 / n) + "\n",
            java.nio.file.StandardOpenOption.CREATE, java.nio.file.StandardOpenOption.APPEND);
    }}
}}
"#
    )
}

#[derive(Debug, Clone)]
pub struct JavaTarget {
    pub file: String,
    pub f: JavaFn,
}

pub fn targets(changed: &attestmr_analysis::diff::ChangedLines, root: &Path) -> Vec<JavaTarget> {
    let mut out = Vec::new();
    for (file, lines) in &changed.touched() {
        let kotlin = file.ends_with(".kt");
        if !(file.ends_with(".java") || kotlin) || crate::step::is_test_path(file) {
            continue;
        }
        let (Ok(a), Ok(b)) = (
            std::fs::read_to_string(root.join("after").join(file)),
            std::fs::read_to_string(root.join("before").join(file)),
        ) else {
            continue;
        };
        let parse = |src: &str| {
            if kotlin {
                kotlin_functions(src, file)
            } else {
                methods(src)
            }
        };
        let old: BTreeSet<String> = parse(&b).into_iter().map(|m| m.name).collect();
        for f in parse(&a) {
            if old.contains(&f.name) && lines.iter().any(|l| (f.start..=f.end).contains(l)) {
                out.push(JavaTarget {
                    file: file.clone(),
                    f,
                });
            }
        }
    }
    out
}

/// Builds `side` with its own build tool and writes its classpath (classes
/// plus dependencies) to `/work/<side>/.pg-cp`.
fn build_script(side: &str, root: &Path) -> String {
    let dir = root.join(side);
    let base = format!("cd /work/{side} && ");
    if dir.join("pom.xml").is_file() {
        format!(
            "({base}mvn -q -B -o compile -DskipTests && mvn -q -B -o dependency:build-classpath -Dmdep.outputFile=/work/{side}/.pg-deps-cp && echo \"/work/{side}/target/classes:$(cat /work/{side}/.pg-deps-cp)\" > /work/{side}/.pg-cp)"
        )
    } else if dir.join("build.gradle").is_file() || dir.join("build.gradle.kts").is_file() {
        // An init script prints the runtime classpath after compiling.
        format!(
            "({base}printf '%s\\n' 'allprojects {{ tasks.register(\"attestmrClasspath\") {{ dependsOn(\"classes\"); doLast {{ def cp = (sourceSets.main.output.classesDirs.files + configurations.runtimeClasspath.files).join(\":\"); new File(\"/work/{side}/.pg-cp\").text = cp }} }} }}' > /work/{side}/.pg-cp.gradle && gradle --no-daemon --offline -q -I /work/{side}/.pg-cp.gradle attestmrClasspath)"
        )
    } else {
        format!("({base}mkdir -p .pg-classes && javac -d .pg-classes $(find . -name '*.java' -not -path './.pg-*' -not -path '*/test/*') && echo /work/{side}/.pg-classes > .pg-cp)")
    }
}

fn spec(
    root: &Path,
    cmd: String,
    network: attestmr_sandbox::Network,
    config: &attestmr_core::config::SandboxConfig,
) -> attestmr_sandbox::SandboxSpec {
    use attestmr_core::config::Language;
    // Maven's image has no Gradle; a Gradle build (Java or Kotlin) uses the
    // Gradle image configured for Kotlin.
    let gradle = ["after", "before"].iter().any(|side| {
        root.join(side).join("build.gradle").is_file()
            || root.join(side).join("build.gradle.kts").is_file()
    });
    let language = if gradle {
        Language::Kotlin
    } else {
        Language::Java
    };
    attestmr_sandbox::SandboxSpec {
        image: config.images.get(&language).cloned().unwrap_or_default(),
        command: vec!["sh".into(), "-c".into(), cmd],
        workdir: root.to_path_buf(),
        env: attestmr_core::languages::sandbox_env(&[language]),
        network,
        limits: attestmr_sandbox::Limits::from_config(config),
        output_limit: config.output_limit_bytes,
        mounts: vec![],
    }
}

/// Dependencies with registry access, then an offline build of both trees.
async fn build(
    root: &Path,
    sandbox: &dyn attestmr_sandbox::Sandbox,
    config: &attestmr_core::config::SandboxConfig,
) -> Result<bool, crate::QualityError> {
    // The same dependency commands `attestmr init` detects, per tree.
    let mut fetch = Vec::new();
    for side in ["before", "after"] {
        for c in &attestmr_analysis::project::detect(&root.join(side)).install_commands {
            fetch.push(format!("(cd /work/{side} && {c})"));
        }
    }
    if !fetch.is_empty() {
        sandbox
            .run(&spec(
                root,
                fetch.join(" && "),
                attestmr_sandbox::Network::Registries(config.registries.clone()),
                config,
            ))
            .await?;
    }
    let script = format!(
        "{} && {}",
        build_script("before", root),
        build_script("after", root)
    );
    let out = sandbox
        .run(&spec(root, script, attestmr_sandbox::Network::Off, config))
        .await?;
    Ok(out.success())
}

/// Compiles and runs the harness for `t` on `side`.
fn run_script(side: &str, t: &JavaTarget, mode: &str, out: &str) -> String {
    let pkg_dir = t.f.package.replace('.', "/");
    let class = if t.f.package.is_empty() {
        "AttestmrHarness".to_owned()
    } else {
        format!("{}.AttestmrHarness", t.f.package)
    };
    format!(
        "mkdir -p /work/.pg-h-{side} && javac -nowarn -cp \"$(cat /work/{side}/.pg-cp)\" -d /work/.pg-h-{side} /work/.pg-h-src-{side}/{pkg_dir}/AttestmrHarness.java && java -cp \"/work/.pg-h-{side}:$(cat /work/{side}/.pg-cp)\" {class} {mode} /work/{out}"
    )
}

fn write_harness(
    root: &Path,
    t: &JavaTarget,
    params: &[(String, Gen)],
    ins: &[Value],
) -> std::io::Result<()> {
    for side in ["before", "after"] {
        let dir = root
            .join(format!(".pg-h-src-{side}"))
            .join(t.f.package.replace('.', "/"));
        std::fs::create_dir_all(&dir)?;
        std::fs::write(dir.join("AttestmrHarness.java"), harness(&t.f, params, ins))?;
        let _ = std::fs::remove_dir_all(root.join(format!(".pg-h-{side}")));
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
    if targets.is_empty() {
        return Ok(results);
    }
    let built =
        targets.iter().any(|t| t.f.params.is_some()) && build(root, sandbox, config).await?;
    for t in targets {
        let display = format!("{}.{}", t.f.class, t.f.name);
        let Some(params) = t.f.params.clone().filter(|_| built) else {
            let reason = if t.f.params.is_none() {
                "an instance, private or overloaded method, or a parameter type with no input generator"
            } else {
                "the project did not build offline"
            };
            results.push(FunctionResult {
                file: t.file,
                function: display,
                verdict: Verdict::Skipped {
                    reason: reason.into(),
                },
            });
            continue;
        };
        let gens: Vec<Gen> = params.iter().map(|(_, g)| g.clone()).collect();
        let ins = inputs(&gens, count, seed(&display));
        write_harness(root, &t, &params, &ins)?;
        let mut outputs: Vec<Vec<Vec<Value>>> = Vec::new();
        for side in ["before", "after"] {
            let out = format!(".pg-equiv-{side}.json");
            let _ = std::fs::remove_file(root.join(&out));
            sandbox
                .run(&spec(
                    root,
                    run_script(side, &t, "equiv", &out),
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
                reason: "the harness did not compile or run against the old code".into(),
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
    let targets: Vec<JavaTarget> = targets(changed, root)
        .into_iter()
        .filter(|t| hot(&t.file) && t.f.params.is_some())
        .collect();
    let mut out = Vec::new();
    if targets.is_empty() || !build(root, sandbox, config).await? {
        return Ok(out);
    }
    for t in targets {
        let Some(params) = t.f.params.clone() else {
            continue;
        };
        let gens: Vec<Gen> = params.iter().map(|(_, g)| g.clone()).collect();
        write_harness(root, &t, &params, &inputs(&gens, 50, 1))?;
        let mut script =
            String::from("set -e\nrm -f /work/.pg-before.times /work/.pg-after.times\n");
        for _ in 0..crate::perf::ROUNDS {
            for side in ["before", "after"] {
                script.push_str(&run_script(side, &t, "perf", &format!(".pg-{side}.times")));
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

    const SRC: &str = r#"package com.acme.cart;

import java.util.List;
import java.util.Map;

public final class Pricing {
    private final int base;

    public Pricing(int base) { this.base = base; }

    public static long total(List<Integer> items, @Nullable Integer fee) {
        long t = 0;
        for (int i : items) {
            t += i;
        }
        return t + (fee == null ? 0 : fee);
    }

    static double convert(double amount, String to, Map<String, Double> rates) {
        return amount * rates.getOrDefault(to, 1.0);
    }

    public int scaled(int x) { return x * base; }

    public static int pick(int[] xs) { return xs.length; }
    public static int pick(String s) { return s.length(); }

    private static void log(String s) { }
}
"#;

    #[test]
    fn static_methods_with_generatable_parameters() {
        let m = methods(SRC);
        let names: Vec<&str> = m.iter().map(|x| x.name.as_str()).collect();
        assert_eq!(names, ["total", "convert", "scaled", "pick", "pick", "log"]);
        assert_eq!(m[0].package, "com.acme.cart");
        assert_eq!(m[0].class, "Pricing");
        assert_eq!((m[0].start, m[0].end), (11, 17));
        assert_eq!(
            m[0].params
                .as_ref()
                .map(|p| p.iter().map(|x| x.0.as_str()).collect::<Vec<_>>()),
            Some(vec!["List<Integer>", "Integer"])
        );
        assert!(m[1].params.is_some(), "package-private static");
        assert!(m[2].params.is_none(), "instance method");
        assert!(m[3].params.is_none() && m[4].params.is_none(), "overloaded");
        assert!(m[5].params.is_none(), "private");
    }

    #[test]
    fn literals() {
        assert_eq!(literal("int[]", &json!([1, -2])), "new int[]{1, -2}");
        assert_eq!(literal("long", &json!(5)), "5L");
        assert_eq!(literal("double", &json!(2.0)), "2.0");
        assert_eq!(literal("String", &json!("a\"ü")), "\"a\\\"\\u00fc\"");
        assert_eq!(
            literal("List<Integer>", &json!([1, 2])),
            "new java.util.ArrayList<Integer>(java.util.Arrays.asList(1, 2))"
        );
        assert_eq!(
            literal("List<Integer>", &json!([])),
            "new java.util.ArrayList<Integer>(java.util.List.of())"
        );
        assert!(literal("Map<String, Double>", &json!({"k0": 1.5})).contains("put(\"k0\", 1.5);"));
        let m = methods(SRC);
        let h = harness(
            &m[0],
            m[0].params.as_ref().unwrap(),
            &[json!([[1, 2], null])],
        );
        assert!(h.starts_with("package com.acme.cart;"));
        assert!(h.contains("return Pricing.total(new java.util.ArrayList<Integer>(java.util.Arrays.asList(1, 2)), null);"), "{h}");
    }

    #[test]
    fn kotlin_top_level_functions_as_static_methods() {
        let src = "package com.acme.cart\n\nfun total(items: List<Int>, fee: Int?): Long {\n    return items.sum().toLong() + (fee ?: 0)\n}\n\nfun label(name: String) = name.uppercase()\n\nprivate fun hidden(x: Int) = x\n\nclass Cart {\n    fun add(x: Int) {}\n}\n";
        let f = kotlin_functions(src, "src/main/kotlin/com/acme/cart/pricing.kt");
        let names: Vec<&str> = f.iter().map(|x| x.name.as_str()).collect();
        assert_eq!(names, ["total", "label", "hidden"], "members are left out");
        assert_eq!(f[0].class, "PricingKt");
        assert_eq!(f[0].package, "com.acme.cart");
        assert_eq!((f[0].start, f[0].end), (3, 5));
        assert_eq!(
            f[0].params
                .as_ref()
                .map(|p| p.iter().map(|x| x.0.as_str()).collect::<Vec<_>>()),
            Some(vec!["List<Integer>", "Integer"])
        );
        assert!(matches!(
            f[0].params.as_ref().unwrap()[1].1,
            Gen::Optional(_)
        ));
        assert!(!f[1].returns_void && f[1].params.is_some());
        assert!(f[2].params.is_none(), "private");
        let h = harness(&f[0], f[0].params.as_ref().unwrap(), &[json!([[1], null])]);
        assert!(h.contains("return PricingKt.total(new java.util.ArrayList<Integer>(java.util.Arrays.asList(1)), null);"), "{h}");
    }
}
