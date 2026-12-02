//! Refactor equivalence: when a change says it keeps behaviour, call each
//! changed function with many generated inputs on the old and the new code
//! and compare. A difference comes with the input that shows it, which is a
//! proof anyone can rerun.
//!
//! Inputs come from the parameters' type annotations and a fixed seed, so a
//! run is reproducible. Functions whose parameters cannot be generated
//! (custom classes) are reported as skipped, not as equivalent; functions
//! that disagree with themselves between two calls (time, randomness) are
//! reported as nondeterministic.

use std::collections::BTreeSet;
use std::path::Path;

use attestmr_analysis::syntax::SourceLanguage;
use serde::Serialize;
use serde_json::{json, Value};

/// Words that mark a change as behaviour-preserving.
pub const REFACTOR_WORDS: &[&str] = &[
    "refactor",
    "no behaviour change",
    "no behavior change",
    "no functional change",
    "behaviour-preserving",
    "behavior-preserving",
    "pure restructuring",
];

pub fn declares_refactor(text: &str) -> bool {
    let t = text.to_ascii_lowercase();
    REFACTOR_WORDS.iter().any(|w| t.contains(w))
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Target {
    pub file: String,
    /// Python module path or JS/TS file path, as the harness imports it.
    pub import: String,
    pub function: String,
    pub language: SourceLanguage,
    /// One generator per parameter.
    pub params: Vec<Gen>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub enum Gen {
    Int,
    Float,
    Bool,
    Str,
    List(Box<Gen>),
    Dict(Box<Gen>),
    Optional(Box<Gen>),
    /// A record with these fields (JSON key, generator), e.g. a Go struct.
    Object(Vec<(String, Gen)>),
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum Verdict {
    Same {
        inputs: usize,
    },
    /// The first input on which old and new code disagree.
    Changed {
        input: Value,
        before: Value,
        after: Value,
    },
    Nondeterministic,
    Skipped {
        reason: String,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct FunctionResult {
    pub file: String,
    pub function: String,
    #[serde(flatten)]
    pub verdict: Verdict,
}

fn split_top(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut depth = 0i32;
    let mut cur = String::new();
    for c in s.chars() {
        match c {
            '[' | '(' | '<' | '{' => depth += 1,
            ']' | ')' | '>' | '}' => depth -= 1,
            ',' if depth == 0 => {
                out.push(std::mem::take(&mut cur));
                continue;
            }
            _ => {}
        }
        cur.push(c);
    }
    if !cur.trim().is_empty() {
        out.push(cur);
    }
    out.into_iter().map(|p| p.trim().to_owned()).collect()
}

/// A generator for a Python or TypeScript type annotation, if it is one we can fill.
pub fn gen_for(annotation: &str) -> Option<Gen> {
    let a = annotation.trim().trim_start_matches("typing.");
    let inner = |s: &str, open: &str| {
        s.strip_prefix(open)
            .and_then(|r| r.strip_suffix(']').or_else(|| r.strip_suffix('>')))
            .map(str::to_owned)
    };
    if let Some(parts) = a
        .contains('|')
        .then(|| a.split('|').map(str::trim).collect::<Vec<_>>())
    {
        let non_null: Vec<&str> = parts
            .iter()
            .copied()
            .filter(|p| !matches!(*p, "None" | "null" | "undefined"))
            .collect();
        if non_null.len() == 1 && non_null.len() < parts.len() {
            return gen_for(non_null[0]).map(|g| Gen::Optional(Box::new(g)));
        }
        return None;
    }
    if let Some(i) = inner(a, "Optional[") {
        return gen_for(&i).map(|g| Gen::Optional(Box::new(g)));
    }
    if let Some(stripped) = a.strip_suffix("[]") {
        return gen_for(stripped).map(|g| Gen::List(Box::new(g)));
    }
    for open in [
        "list[",
        "List[",
        "Sequence[",
        "Iterable[",
        "tuple[",
        "Tuple[",
        "Array<",
        "ReadonlyArray<",
    ] {
        if let Some(i) = inner(a, open) {
            let first = split_top(&i).into_iter().next()?;
            return gen_for(first.trim_end_matches(", ...")).map(|g| Gen::List(Box::new(g)));
        }
    }
    for open in ["dict[", "Dict[", "Mapping[", "Record<"] {
        if let Some(i) = inner(a, open) {
            let kv = split_top(&i);
            if kv.len() == 2 && matches!(kv[0].as_str(), "str" | "string") {
                return gen_for(&kv[1]).map(|g| Gen::Dict(Box::new(g)));
            }
            return None;
        }
    }
    match a {
        "int" | "number" | "bigint" => Some(Gen::Int),
        "float" | "Decimal" => Some(Gen::Float),
        "bool" | "boolean" => Some(Gen::Bool),
        "str" | "string" => Some(Gen::Str),
        _ => None,
    }
}

/// Small deterministic generator (SplitMix64): runs are reproducible.
struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
    fn below(&mut self, n: u64) -> u64 {
        self.next() % n.max(1)
    }
}

fn value(g: &Gen, rng: &mut Rng, edge: Option<usize>) -> Value {
    match g {
        Gen::Int => {
            const EDGES: [i64; 9] = [0, 1, -1, 2, 10, -10, 100, 999, -1000];
            match edge {
                Some(i) => json!(EDGES[i % EDGES.len()]),
                None => json!(rng.below(2001) as i64 - 1000),
            }
        }
        Gen::Float => match edge {
            Some(i) => json!([0.0, 1.5, -2.25, 0.1, 1e6][i % 5]),
            None => json!((rng.below(200_001) as f64 - 100_000.0) / 100.0),
        },
        Gen::Bool => json!(match edge {
            Some(i) => i % 2 == 0,
            None => rng.below(2) == 0,
        }),
        Gen::Str => {
            const EDGES: [&str; 8] = ["", "a", "abc", "A b", "ünïcödé", "0", " x ", "a,b;c"];
            match edge {
                Some(i) => json!(EDGES[i % EDGES.len()]),
                None => {
                    let len = rng.below(8);
                    let s: String = (0..len)
                        .map(|_| (b'a' + rng.below(26) as u8) as char)
                        .collect();
                    json!(s)
                }
            }
        }
        Gen::List(inner) => {
            let len = match edge {
                Some(i) => i % 3,
                None => rng.below(6) as usize,
            };
            json!((0..len)
                .map(|k| value(inner, rng, edge.map(|e| e + k)))
                .collect::<Vec<_>>())
        }
        Gen::Dict(inner) => {
            let len = match edge {
                Some(i) => i % 3,
                None => rng.below(4) as usize,
            };
            let map: serde_json::Map<String, Value> = (0..len)
                .map(|k| (format!("k{k}"), value(inner, rng, edge.map(|e| e + k))))
                .collect();
            Value::Object(map)
        }
        Gen::Optional(inner) => {
            if edge == Some(0) || (edge.is_none() && rng.below(6) == 0) {
                Value::Null
            } else {
                value(inner, rng, edge)
            }
        }
        Gen::Object(fields) => Value::Object(
            fields
                .iter()
                .enumerate()
                .map(|(k, (name, g))| (name.clone(), value(g, rng, edge.map(|e| e + k))))
                .collect(),
        ),
    }
}

/// `count` argument lists: edge values first, then random ones.
pub fn inputs(params: &[Gen], count: usize, seed: u64) -> Vec<Value> {
    let mut rng = Rng(seed);
    (0..count)
        .map(|i| {
            let edge = (i < 12).then_some(i);
            json!(params
                .iter()
                .map(|g| value(g, &mut rng, edge))
                .collect::<Vec<_>>())
        })
        .collect()
}

/// Top-level functions in `source` that overlap the changed `lines`, with
/// their parameter generators (`None` when a parameter cannot be generated).
pub fn changed_functions(
    language: SourceLanguage,
    file: &str,
    source: &str,
    lines: &BTreeSet<u32>,
) -> Vec<(String, Option<Vec<Gen>>)> {
    let mut out = Vec::new();
    for (name, start, end) in attestmr_analysis::interface::definitions(language, source) {
        if name.contains('.')
            || name.starts_with('_')
            || !lines.iter().any(|l| (start..=end).contains(l))
        {
            continue;
        }
        let header: String = source
            .lines()
            .skip(start as usize - 1)
            .take(8)
            .collect::<Vec<_>>()
            .join(" ");
        let Some(open) = header.find('(') else {
            continue;
        };
        let mut depth = 0;
        let mut close = None;
        for (i, c) in header[open..].char_indices() {
            match c {
                '(' => depth += 1,
                ')' => {
                    depth -= 1;
                    if depth == 0 {
                        close = Some(open + i);
                        break;
                    }
                }
                _ => {}
            }
        }
        let Some(close) = close else { continue };
        let params: Option<Vec<Gen>> = split_top(&header[open + 1..close])
            .into_iter()
            .filter(|p| !p.is_empty() && p != "self" && !p.starts_with('*') && p != "/")
            .map(|p| {
                let p = p.split('=').next().unwrap_or("").trim().to_owned();
                match p.split_once(':') {
                    Some((_, ty)) => gen_for(ty),
                    None => (language == SourceLanguage::Python).then_some(Gen::Int),
                }
            })
            .collect();
        let _ = file;
        out.push((name, params));
    }
    out
}

pub fn python_import(file: &str) -> String {
    let f = file
        .strip_prefix("src/")
        .unwrap_or(file)
        .trim_end_matches(".py");
    f.trim_end_matches("/__init__").replace('/', ".")
}

/// Calls the function on every input twice and writes JSON results; an
/// exception is recorded by its type name, a result by its repr.
pub const PY_HARNESS: &str = r#"import importlib, json, sys
sys.path[:0] = ["/work/.pg-deps", "/work", "/work/src"]
mod = importlib.import_module(sys.argv[1])
fn = getattr(mod, sys.argv[2])
def call(args):
    try:
        return {"ok": repr(fn(*args))}
    except Exception as e:
        return {"err": type(e).__name__}
results = []
for args in json.load(open(sys.argv[3])):
    results.append([call(args), call(args)])
json.dump(results, open(sys.argv[4], "w"))
"#;

pub const JS_HARNESS: &str = r#"const fs = require("node:fs");
(async () => {
  const mod = await import(process.argv[2]);
  const fn = mod[process.argv[3]];
  const show = (v) => { try { return JSON.stringify(v) ?? String(v); } catch { return String(v); } };
  const call = async (args) => { try { return { ok: show(await fn(...args)) }; } catch (e) { return { err: (e && e.constructor && e.constructor.name) || "Error" }; } };
  const out = [];
  for (const args of JSON.parse(fs.readFileSync(process.argv[4], "utf8"))) out.push([await call(args), await call(args)]);
  fs.writeFileSync(process.argv[5], JSON.stringify(out));
})();
"#;

/// Compares the two runs' results. `before` and `after` hold, per input,
/// the two calls' results.
pub fn compare(inputs: &[Value], before: &[Vec<Value>], after: &[Vec<Value>]) -> Verdict {
    if before.len() != inputs.len() || after.len() != inputs.len() {
        return Verdict::Skipped {
            reason: "the harness did not finish every input".into(),
        };
    }
    if before
        .iter()
        .any(|pair| pair.len() == 2 && pair[0] != pair[1])
    {
        return Verdict::Nondeterministic;
    }
    for (i, input) in inputs.iter().enumerate() {
        let (b, a) = (&before[i][0], &after[i][0]);
        if b != a {
            return Verdict::Changed {
                input: input.clone(),
                before: b.clone(),
                after: a.clone(),
            };
        }
    }
    Verdict::Same {
        inputs: inputs.len(),
    }
}

/// The harness script's file name for a language.
pub fn harness_file(language: SourceLanguage) -> (&'static str, &'static str) {
    match language {
        SourceLanguage::Python => (".pg-equiv.py", PY_HARNESS),
        _ => (".pg-equiv.cjs", JS_HARNESS),
    }
}

/// Command that runs the harness for `target` in the work directory.
pub fn harness_command(t: &Target) -> String {
    let q = |s: &str| format!("'{}'", s.replace('\'', "'\\''"));
    match t.language {
        SourceLanguage::Python => format!(
            "python .pg-equiv.py {} {} .pg-equiv-in.json .pg-equiv-out.json",
            q(&t.import),
            q(&t.function)
        ),
        // Node 22 runs TypeScript with erasable syntax when types are stripped.
        _ => format!(
            "node --experimental-strip-types --no-warnings .pg-equiv.cjs {} {} .pg-equiv-in.json .pg-equiv-out.json",
            q(&format!("/work/{}", t.import)),
            q(&t.function)
        ),
    }
}

pub fn exists_in(root: &Path, file: &str) -> bool {
    root.join(file).is_file()
}

/// Writes the tree of `rev` into `dir` (any commit, branch or tag).
pub(crate) async fn export_rev(
    repo: &Path,
    rev: &str,
    dir: &Path,
) -> Result<(), crate::QualityError> {
    std::fs::create_dir_all(dir)?;
    let archive = tokio::process::Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(["archive", "--format=tar", rev])
        .output()
        .await?;
    if !archive.status.success() {
        return Err(crate::QualityError::Config(format!(
            "cannot read {rev}: {}",
            String::from_utf8_lossy(&archive.stderr).trim()
        )));
    }
    let mut tar = tokio::process::Command::new("tar")
        .arg("-x")
        .arg("-C")
        .arg(dir)
        .stdin(std::process::Stdio::piped())
        .spawn()?;
    if let Some(mut stdin) = tar.stdin.take() {
        use tokio::io::AsyncWriteExt;
        stdin.write_all(&archive.stdout).await?;
    }
    tar.wait().await?;
    Ok(())
}

/// Compares every changed, generatable function between `base` and `head`.
pub async fn check(
    repo: &Path,
    base: &str,
    head: &str,
    project: &attestmr_core::config::ProjectConfig,
    sandbox: &dyn attestmr_sandbox::Sandbox,
    config: &attestmr_core::config::SandboxConfig,
    count: usize,
) -> Result<Vec<FunctionResult>, crate::QualityError> {
    let changed = attestmr_analysis::diff::changed_lines(repo, base, head)
        .map_err(|e| crate::QualityError::Config(e.to_string()))?;
    let tmp = tempfile::tempdir()?;
    export_rev(repo, base, &tmp.path().join("before")).await?;
    export_rev(repo, head, &tmp.path().join("after")).await?;
    let mut results = Vec::new();
    // A monorepo component is compared on its own folder, so every harness
    // finds its build at the root, as in a single project.
    for (folder, part) in by_component(&changed, project) {
        if folder.is_empty() {
            results.extend(check_in(tmp.path(), &part, project, sandbox, config, count).await?);
            continue;
        }
        let trees = component_trees(tmp.path(), &folder)?;
        let view = project.for_file(&format!("{folder}/x"));
        for mut r in check_in(trees.path(), &part, &view, sandbox, config, count).await? {
            r.file = format!("{folder}/{}", r.file);
            results.push(r);
        }
    }
    Ok(results)
}

/// Changed lines grouped by the component folder that holds them (deepest
/// wins), with paths relative to that folder; `""` holds the rest.
pub fn by_component(
    changed: &attestmr_analysis::diff::ChangedLines,
    project: &attestmr_core::config::ProjectConfig,
) -> Vec<(String, attestmr_analysis::diff::ChangedLines)> {
    let mut groups: std::collections::BTreeMap<String, attestmr_analysis::diff::ChangedLines> =
        std::collections::BTreeMap::new();
    let folder_of = |file: &str| -> String {
        project
            .components
            .iter()
            .filter(|c| c.contains(file))
            .map(|c| c.path.trim_matches('/').trim_start_matches("./").to_owned())
            .filter(|p| !p.is_empty() && p != ".")
            .max_by_key(String::len)
            .unwrap_or_default()
    };
    for (file, lines) in &changed.files {
        let folder = folder_of(file);
        let rel = file
            .strip_prefix(&format!("{folder}/"))
            .unwrap_or(file)
            .to_owned();
        groups
            .entry(folder)
            .or_default()
            .files
            .insert(rel, lines.clone());
    }
    for (file, lines) in &changed.removed_at {
        let folder = folder_of(file);
        let rel = file
            .strip_prefix(&format!("{folder}/"))
            .unwrap_or(file)
            .to_owned();
        groups
            .entry(folder)
            .or_default()
            .removed_at
            .insert(rel, lines.clone());
    }
    groups.into_iter().collect()
}

/// The `before` and `after` trees of one component folder, copied into a
/// new directory.
pub fn component_trees(root: &Path, folder: &str) -> std::io::Result<tempfile::TempDir> {
    let out = tempfile::tempdir()?;
    for side in ["before", "after"] {
        let from = root.join(side).join(folder);
        let to = out.path().join(side);
        if from.is_dir() {
            copy_dir(&from, &to)?;
        } else {
            std::fs::create_dir_all(&to)?;
        }
    }
    Ok(out)
}

fn copy_dir(from: &Path, to: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(to)?;
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        let ty = entry.file_type()?;
        let target = to.join(entry.file_name());
        if ty.is_dir() {
            copy_dir(&entry.path(), &target)?;
        } else if ty.is_file() {
            std::fs::copy(entry.path(), target)?;
        }
    }
    Ok(())
}

/// The comparison on trees under `root`/before and `root`/after.
async fn check_in(
    root: &Path,
    changed: &attestmr_analysis::diff::ChangedLines,
    project: &attestmr_core::config::ProjectConfig,
    sandbox: &dyn attestmr_sandbox::Sandbox,
    config: &attestmr_core::config::SandboxConfig,
    count: usize,
) -> Result<Vec<FunctionResult>, crate::QualityError> {
    use attestmr_core::config::Language;
    use attestmr_sandbox::{Limits, Network, SandboxSpec};
    let (before_dir, after_dir) = (root.join("before"), root.join("after"));
    let mut targets: Vec<(Target, Option<String>)> = Vec::new();
    let mut results = Vec::new();
    for (file, lines) in &changed.touched() {
        let Some(lang) = attestmr_analysis::syntax::language_for_path(Path::new(file)) else {
            continue;
        };
        if lang == SourceLanguage::Rust || crate::step::is_test_path(file) {
            continue;
        }
        let (Ok(after_src), Ok(before_src)) = (
            std::fs::read_to_string(after_dir.join(file)),
            std::fs::read_to_string(before_dir.join(file)),
        ) else {
            continue;
        };
        let before_names: BTreeSet<String> =
            attestmr_analysis::interface::definitions(lang, &before_src)
                .into_iter()
                .map(|(n, _, _)| n)
                .collect();
        for (function, params) in changed_functions(lang, file, &after_src, lines) {
            // A function new in this change has no old behaviour to keep.
            if !before_names.contains(&function) {
                continue;
            }
            let import = if lang == SourceLanguage::Python {
                python_import(file)
            } else {
                file.clone()
            };
            match params {
                Some(params) => targets.push((
                    Target {
                        file: file.clone(),
                        import,
                        function,
                        language: lang,
                        params,
                    },
                    None,
                )),
                None => results.push(FunctionResult {
                    file: file.clone(),
                    function,
                    verdict: Verdict::Skipped {
                        reason: "a parameter type has no input generator (custom classes)".into(),
                    },
                }),
            }
        }
    }
    results.extend(crate::go_harness::check(changed, root, sandbox, config, count).await?);
    results.extend(crate::php_harness::check(changed, root, sandbox, config, count).await?);
    results.extend(crate::java_harness::check(changed, root, sandbox, config, count).await?);
    results.extend(crate::rust_harness::check(changed, root, sandbox, config, count).await?);
    results.extend(crate::csharp_harness::check(changed, root, sandbox, config, count).await?);
    results.extend(crate::dart_harness::check(changed, root, sandbox, config, count).await?);
    results.extend(crate::ruby_harness::check(changed, root, sandbox, config, count).await?);
    results.extend(crate::swift_harness::check(changed, root, sandbox, config, count).await?);
    if targets.is_empty() {
        return Ok(results);
    }
    let env = attestmr_core::languages::sandbox_env(&project.languages);
    let run = |dir: &Path, lang: SourceLanguage, cmd: String, network: Network| {
        let language = if lang == SourceLanguage::Python {
            Language::Python
        } else {
            Language::Typescript
        };
        SandboxSpec {
            image: config.images.get(&language).cloned().unwrap_or_default(),
            command: vec!["sh".into(), "-c".into(), cmd],
            workdir: dir.to_path_buf(),
            env: env.clone(),
            network,
            limits: Limits::from_config(config),
            output_limit: config.output_limit_bytes,
            mounts: vec![],
            docker: None,
        }
    };
    let first_lang = targets[0].0.language;
    for dir in [&before_dir, &after_dir] {
        for cmd in &project.install_commands {
            let out = sandbox
                .run(&run(
                    dir,
                    first_lang,
                    cmd.clone(),
                    Network::Registries(config.registries.clone()),
                ))
                .await?;
            if !out.success() {
                return Err(crate::QualityError::Config(format!(
                    "`{cmd}` failed while preparing the comparison"
                )));
            }
        }
    }
    for (t, _) in targets {
        // A fixed seed per function keeps the inputs the same between runs.
        let seed = t.function.bytes().fold(0xcbf2_9ce4_8422_2325u64, |h, b| {
            (h ^ u64::from(b)).wrapping_mul(0x100_0000_01b3)
        });
        let ins = inputs(&t.params, count, seed);
        let mut outputs: Vec<Vec<Vec<Value>>> = Vec::new();
        for dir in [&before_dir, &after_dir] {
            let (name, script) = harness_file(t.language);
            std::fs::write(dir.join(name), script)?;
            std::fs::write(
                dir.join(".pg-equiv-in.json"),
                serde_json::to_string(&ins).unwrap_or_default(),
            )?;
            let _ = std::fs::remove_file(dir.join(".pg-equiv-out.json"));
            sandbox
                .run(&run(dir, t.language, harness_command(&t), Network::Off))
                .await?;
            let parsed: Vec<Vec<Value>> = std::fs::read_to_string(dir.join(".pg-equiv-out.json"))
                .ok()
                .and_then(|s| serde_json::from_str(&s).ok())
                .unwrap_or_default();
            outputs.push(parsed);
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
            function: t.function,
            verdict,
        });
    }
    Ok(results)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generators_from_annotations() {
        assert_eq!(gen_for("int"), Some(Gen::Int));
        assert_eq!(gen_for("list[int]"), Some(Gen::List(Box::new(Gen::Int))));
        assert_eq!(
            gen_for("Optional[str]"),
            Some(Gen::Optional(Box::new(Gen::Str)))
        );
        assert_eq!(
            gen_for("str | None"),
            Some(Gen::Optional(Box::new(Gen::Str)))
        );
        assert_eq!(
            gen_for("dict[str, float]"),
            Some(Gen::Dict(Box::new(Gen::Float)))
        );
        assert_eq!(gen_for("number[]"), Some(Gen::List(Box::new(Gen::Int))));
        assert_eq!(
            gen_for("Record<string, boolean>"),
            Some(Gen::Dict(Box::new(Gen::Bool)))
        );
        assert_eq!(gen_for("Invoice"), None);
    }

    #[test]
    fn inputs_are_reproducible_and_start_with_edges() {
        let p = vec![Gen::Int, Gen::Str];
        assert_eq!(inputs(&p, 50, 7), inputs(&p, 50, 7));
        assert_eq!(inputs(&p, 1, 7)[0], json!([0, ""]));
    }

    #[test]
    fn functions_on_changed_lines() {
        let src = "def total(xs: list[int]) -> int:\n    return sum(xs)\n\n\ndef charge(invoice: Invoice) -> None:\n    pass\n\n\ndef untouched(a):\n    return a\n";
        let f = changed_functions(SourceLanguage::Python, "app.py", src, &[2, 6].into());
        assert_eq!(
            f[0],
            (
                "total".to_owned(),
                Some(vec![Gen::List(Box::new(Gen::Int))])
            )
        );
        assert_eq!(
            f[1],
            ("charge".to_owned(), None),
            "custom classes cannot be generated"
        );
        assert_eq!(f.len(), 2);
        assert_eq!(python_import("src/shop/cart.py"), "shop.cart");
    }

    #[test]
    fn verdicts() {
        let ins = vec![json!([1]), json!([2])];
        let r = |v: &str| vec![json!({"ok": v}), json!({"ok": v})];
        assert_eq!(
            compare(&ins, &[r("1"), r("2")], &[r("1"), r("2")]),
            Verdict::Same { inputs: 2 }
        );
        assert_eq!(
            compare(&ins, &[r("1"), r("2")], &[r("1"), r("3")]),
            Verdict::Changed {
                input: json!([2]),
                before: json!({"ok": "2"}),
                after: json!({"ok": "3"})
            }
        );
        let flaky = vec![vec![json!({"ok": "1"}), json!({"ok": "2"})], r("2")];
        assert_eq!(
            compare(&ins, &flaky, &[r("1"), r("2")]),
            Verdict::Nondeterministic
        );
    }

    #[test]
    fn changes_split_by_component_folder() {
        let project: attestmr_core::Config = attestmr_core::Config::from_toml(
            "[[project.components]]\nname = \"billing\"\npath = \"services/billing\"\n[[project.components]]\nname = \"api\"\npath = \"services/billing/api\"\n",
        )
        .unwrap();
        let mut changed = attestmr_analysis::diff::ChangedLines::default();
        changed
            .files
            .insert("services/billing/src/A.java".into(), [3].into());
        changed
            .files
            .insert("services/billing/api/B.java".into(), [4].into());
        changed.files.insert("tools/c.py".into(), [5].into());
        let groups = by_component(&changed, &project.project);
        let keys: Vec<(&str, Vec<&String>)> = groups
            .iter()
            .map(|(f, c)| (f.as_str(), c.files.keys().collect()))
            .collect();
        assert_eq!(
            keys,
            [
                ("", vec![&"tools/c.py".to_owned()]),
                ("services/billing", vec![&"src/A.java".to_owned()]),
                ("services/billing/api", vec![&"B.java".to_owned()]),
            ],
            "the deepest folder wins"
        );
    }
}
