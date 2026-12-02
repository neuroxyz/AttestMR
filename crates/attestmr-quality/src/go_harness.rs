//! Go for the refactor check and performance timing. Changed functions are
//! found from their signatures; a test file generated into the function's
//! own package calls it with the generated inputs, so unexported functions
//! work too, and `go test` builds and runs it on the old and the new code.

use std::collections::BTreeSet;
use std::path::Path;
use std::sync::LazyLock;

use regex::Regex;
use serde_json::Value;

use crate::equivalence::{compare, inputs, FunctionResult, Gen, Verdict};

/// A function's parameters (Go type and generator) and result count. A
/// method's receiver is built like a parameter and passed first.
#[derive(Debug, Clone, PartialEq)]
pub struct GoSig {
    pub receiver: Option<(String, Gen)>,
    pub params: Vec<(String, Gen)>,
    pub results: usize,
}

impl GoSig {
    /// Generators in input order: the receiver, then the parameters.
    pub fn gens(&self) -> Vec<Gen> {
        self.receiver
            .iter()
            .chain(&self.params)
            .map(|(_, g)| g.clone())
            .collect()
    }
}

static FUNC: LazyLock<Option<Regex>> = LazyLock::new(|| {
    // Groups: receiver type, name, type parameters, parameters, results.
    // A generic receiver (`Stack[T]`) does not match and is left out.
    Regex::new(r"(?m)^func\s+(?:\(\s*(?:\w+\s+)?\*?(\w+)\s*\)\s*)?([A-Za-z_]\w*)\s*(\[[^\]]*\])?\s*\(([^)]*)\)\s*([^{]*)\{").ok()
});

/// A named type declared in the package.
#[derive(Debug, Clone, PartialEq)]
pub enum GoType {
    /// Exported fields: JSON key and Go type. Unexported fields cannot be
    /// set through encoding/json and stay at their zero value.
    Struct(Vec<(String, String)>),
    /// `type Cents int` and the like.
    Named(String),
}

pub type Types = std::collections::BTreeMap<String, GoType>;

static STRUCT: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"(?ms)^type\s+([A-Za-z_]\w*)\s+struct\s*\{(.*?)^\}").ok());
static NAMED: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(r"(?m)^type\s+([A-Za-z_]\w*)\s+(\[\]\w+|map\[string\]\w+|\w+)\s*$").ok()
});
static TAG: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(r#"json:"([^",]*)"#).ok());

/// Struct and named types declared in the sources of one package.
pub fn package_types(sources: &[String]) -> Types {
    let mut out = Types::new();
    for src in sources {
        for c in STRUCT
            .as_ref()
            .into_iter()
            .flat_map(|r| r.captures_iter(src))
        {
            let mut fields = Vec::new();
            for line in c[2].lines() {
                let line = line.split("//").next().unwrap_or("").trim();
                let (decl, tag) = match line.find('`') {
                    Some(i) => (&line[..i], &line[i..]),
                    None => (line, ""),
                };
                // `Qty, Max int`: the type is the last word, the names come before.
                let Some((names, ty)) = decl.trim().rsplit_once(char::is_whitespace) else {
                    continue; // embedded field or blank line
                };
                let (names, ty) = (names.trim(), ty.trim());
                if names.is_empty() {
                    continue;
                }
                let key = TAG
                    .as_ref()
                    .and_then(|r| r.captures(tag))
                    .map(|t| t[1].to_owned())
                    .filter(|k| !k.is_empty());
                if key.as_deref() == Some("-") {
                    continue;
                }
                for name in names.split(',').map(str::trim).filter(|n| !n.is_empty()) {
                    if name.starts_with(|ch: char| ch.is_ascii_uppercase()) {
                        fields.push((
                            key.clone().unwrap_or_else(|| name.to_owned()),
                            ty.to_owned(),
                        ));
                    }
                }
            }
            out.insert(c[1].to_owned(), GoType::Struct(fields));
        }
        for c in NAMED
            .as_ref()
            .into_iter()
            .flat_map(|r| r.captures_iter(src))
        {
            if &c[2] != "struct" && &c[2] != "interface" {
                out.entry(c[1].to_owned())
                    .or_insert_with(|| GoType::Named(c[2].to_owned()));
            }
        }
    }
    out
}

/// A generator for a Go type, if it is one we can fill.
pub fn gen_for(ty: &str, types: &Types) -> Option<Gen> {
    gen_depth(ty, types, 0)
}

fn gen_depth(ty: &str, types: &Types, depth: u32) -> Option<Gen> {
    let t = ty.trim();
    // Self-referencing types (a tree node) would recurse for ever.
    if depth > 8 {
        return None;
    }
    if let Some(inner) = t.strip_prefix('*') {
        return gen_depth(inner, types, depth + 1).map(|g| Gen::Optional(Box::new(g)));
    }
    if let Some(inner) = t.strip_prefix("[]") {
        return gen_depth(inner, types, depth + 1).map(|g| Gen::List(Box::new(g)));
    }
    if let Some(rest) = t.strip_prefix("map[string]") {
        return gen_depth(rest, types, depth + 1).map(|g| Gen::Dict(Box::new(g)));
    }
    match t {
        // Unsigned types are left out: generated inputs include negatives.
        "int" | "int64" | "int32" => Some(Gen::Int),
        "float64" | "float32" => Some(Gen::Float),
        "bool" => Some(Gen::Bool),
        "string" => Some(Gen::Str),
        _ => match types.get(t)? {
            GoType::Named(under) => gen_depth(under, types, depth + 1),
            GoType::Struct(fields) => fields
                .iter()
                .map(|(k, ft)| gen_depth(ft, types, depth + 1).map(|g| (k.clone(), g)))
                .collect::<Option<Vec<_>>>()
                .map(Gen::Object),
        },
    }
}

fn split_params(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let (mut depth, mut cur) = (0i32, String::new());
    for c in s.chars() {
        match c {
            '[' | '(' | '{' => depth += 1,
            ']' | ')' | '}' => depth -= 1,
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

/// Parameter types, with Go's `a, b int` grouping resolved.
fn param_types(list: &str) -> Option<Vec<String>> {
    let items = split_params(list);
    let mut types: Vec<Option<String>> = Vec::new();
    for item in &items {
        match item.split_once(char::is_whitespace) {
            Some((_, ty)) => types.push(Some(ty.trim().to_owned())),
            None => types.push(None),
        }
    }
    // A bare name takes the type of the next typed parameter.
    let mut next: Option<String> = None;
    for t in types.iter_mut().rev() {
        match t {
            Some(ty) => next = Some(ty.clone()),
            None => *t = Some(next.clone()?),
        }
    }
    types.into_iter().collect()
}

fn result_count(s: &str) -> usize {
    let s = s.trim();
    if s.is_empty() {
        0
    } else if let Some(inner) = s.strip_prefix('(').and_then(|r| r.strip_suffix(')')) {
        param_types(inner)
            .map(|t| t.len())
            .unwrap_or_else(|| split_params(inner).len())
    } else {
        1
    }
}

/// Top-level functions: name, first and last line, and the signature when
/// every parameter can be generated.
pub fn functions(src: &str, types: &Types) -> Vec<(String, u32, u32, Option<GoSig>)> {
    let Some(re) = FUNC.as_ref() else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for c in re.captures_iter(src) {
        let (Some(all), Some(name)) = (c.get(0), c.get(2)) else {
            continue;
        };
        let receiver = c.get(1).map(|m| m.as_str().to_owned());
        let line_of = |pos: usize| src[..pos].matches('\n').count() as u32 + 1;
        let start = line_of(all.start());
        // The body ends where its braces balance.
        let mut depth = 0i32;
        let mut end = start;
        for (i, ch) in src[all.end() - 1..].char_indices() {
            match ch {
                '{' => depth += 1,
                '}' => {
                    depth -= 1;
                    if depth == 0 {
                        end = line_of(all.end() - 1 + i);
                        break;
                    }
                }
                _ => {}
            }
        }
        // Generic functions need type arguments we cannot pick.
        let sig = if c.get(3).is_some() {
            None
        } else {
            let recv = match &receiver {
                Some(r) => gen_for(r, types).map(|g| Some((r.clone(), g))),
                None => Some(None),
            };
            recv.and_then(|receiver| {
                param_types(c.get(4).map_or("", |m| m.as_str())).and_then(|types_| {
                    let params: Option<Vec<(String, Gen)>> = types_
                        .into_iter()
                        .map(|t| gen_for(&t, types).map(|g| (t, g)))
                        .collect();
                    params.map(|params| GoSig {
                        receiver,
                        params,
                        results: result_count(c.get(5).map_or("", |m| m.as_str())),
                    })
                })
            })
        };
        let name = match &receiver {
            Some(r) => format!("{r}.{}", name.as_str()),
            None => name.as_str().to_owned(),
        };
        out.push((name, start, end.max(start), sig));
    }
    out
}

fn package_of(src: &str) -> Option<String> {
    src.lines().find_map(|l| {
        l.trim()
            .strip_prefix("package ")
            .map(|p| p.trim().to_owned())
    })
}

/// The generated test file: TestAttestmrEquiv writes each input's result
/// twice (to spot nondeterminism); TestAttestmrPerf writes milliseconds per
/// pass over all inputs.
pub fn harness(package: &str, function: &str, sig: &GoSig) -> String {
    let mut decode = String::new();
    let mut args = Vec::new();
    // Inputs: the receiver first (for a method), then the parameters.
    let offset = usize::from(sig.receiver.is_some());
    if let Some((ty, _)) = &sig.receiver {
        decode.push_str(&format!(
            "\tvar rcv {ty}\n\tif err := json.Unmarshal(in[0], &rcv); err != nil {{\n\t\treturn nil, false\n\t}}\n"
        ));
    }
    for (i, (ty, _)) in sig.params.iter().enumerate() {
        let k = i + offset;
        decode.push_str(&format!(
            "\tvar a{i} {ty}\n\tif err := json.Unmarshal(in[{k}], &a{i}); err != nil {{\n\t\treturn nil, false\n\t}}\n"
        ));
        args.push(format!("a{i}"));
    }
    let args = args.join(", ");
    // A method is called on the decoded receiver, whose state afterwards is
    // part of the result: a pointer method's effect is its behaviour.
    let (function, after_state) = match (&sig.receiver, function.rsplit_once('.')) {
        (Some(_), Some((_, method))) => (format!("rcv.{method}"), vec!["rcv".to_owned()]),
        _ => (function.to_owned(), Vec::new()),
    };
    let results: Vec<String> = (0..sig.results).map(|i| format!("r{i}")).collect();
    let shown_values: Vec<String> = results.iter().cloned().chain(after_state).collect();
    let (shown, discarded) = if results.is_empty() {
        (
            format!(
                "\t\t{function}({args})\n\t\treturn attestmrShow({})\n",
                shown_values.join(", ")
            ),
            format!("\t\t{function}({args})\n"),
        )
    } else {
        let blanks = vec!["_"; results.len()].join(", ");
        (
            format!(
                "\t\t{} := {function}({args})\n\t\treturn attestmrShow({})\n",
                results.join(", "),
                shown_values.join(", ")
            ),
            format!("\t\t{blanks} = {function}({args})\n"),
        )
    };
    format!(
        r#"package {package}

import (
	"encoding/json"
	"fmt"
	"os"
	"testing"
	"time"
)

func attestmrShow(vs ...any) string {{
	out := make([]any, len(vs))
	for i, v := range vs {{
		if e, ok := v.(error); ok {{
			out[i] = "error " + fmt.Sprintf("%T", e)
		}} else {{
			out[i] = v
		}}
	}}
	b, err := json.Marshal(out)
	if err != nil {{
		return fmt.Sprintf("%#v", out)
	}}
	return string(b)
}}

// attestmrBind decodes the arguments once and returns the call, so that
// timing measures the function and not the decoding.
func attestmrBind(in []json.RawMessage) (func() string, bool) {{
	if len(in) < {n} {{
		return nil, false
	}}
{decode}	return func() string {{
{shown}	}}, true
}}

func attestmrBindQuiet(in []json.RawMessage) (func(), bool) {{
	if len(in) < {n} {{
		return nil, false
	}}
{decode}	return func() {{
		defer func() {{ _ = recover() }}()
{discarded}	}}, true
}}

func attestmrCall(in []json.RawMessage) (res map[string]any) {{
	defer func() {{
		if r := recover(); r != nil {{
			res = map[string]any{{"err": "panic"}}
		}}
	}}()
	f, ok := attestmrBind(in)
	if !ok {{
		return map[string]any{{"err": "input"}}
	}}
	return map[string]any{{"ok": f()}}
}}

func attestmrInputs(t *testing.T) [][]json.RawMessage {{
	raw, err := os.ReadFile(os.Getenv("ATTESTMR_IN"))
	if err != nil {{
		t.Fatal(err)
	}}
	var ins [][]json.RawMessage
	if err := json.Unmarshal(raw, &ins); err != nil {{
		t.Fatal(err)
	}}
	return ins
}}

func TestAttestmrEquiv(t *testing.T) {{
	out := [][]map[string]any{{}}
	out = out[:0]
	for _, in := range attestmrInputs(t) {{
		out = append(out, []map[string]any{{attestmrCall(in), attestmrCall(in)}})
	}}
	b, _ := json.Marshal(out)
	if err := os.WriteFile(os.Getenv("ATTESTMR_OUT"), b, 0o644); err != nil {{
		t.Fatal(err)
	}}
}}

func TestAttestmrPerf(t *testing.T) {{
	var calls []func()
	for _, in := range attestmrInputs(t) {{
		if f, ok := attestmrBindQuiet(in); ok {{
			calls = append(calls, f)
		}}
	}}
	once := func() {{
		for _, f := range calls {{
			f()
		}}
	}}
	once()
	n, start := 0, time.Now()
	for time.Since(start) < 200*time.Millisecond {{
		once()
		n++
	}}
	ms := float64(time.Since(start).Microseconds()) / 1000 / float64(n)
	f, err := os.OpenFile(os.Getenv("ATTESTMR_OUT"), os.O_APPEND|os.O_CREATE|os.O_WRONLY, 0o644)
	if err != nil {{
		t.Fatal(err)
	}}
	defer f.Close()
	fmt.Fprintf(f, "%f\n", ms)
}}
"#,
        n = sig.params.len() + offset
    )
}

pub const HARNESS_FILE: &str = "attestmr_harness_test.go";

/// A changed Go function present in both versions.
#[derive(Debug, Clone)]
pub struct GoTarget {
    pub file: String,
    pub function: String,
    pub sig: Option<GoSig>,
}

/// The non-test Go sources of the package in `dir`.
fn package_sources(root: &Path, dir: &str) -> Vec<String> {
    std::fs::read_dir(root.join(dir))
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| {
            let n = e.file_name().to_string_lossy().into_owned();
            n.ends_with(".go") && !n.ends_with("_test.go")
        })
        .filter_map(|e| std::fs::read_to_string(e.path()).ok())
        .collect()
}

/// Changed Go functions that exist in both the `before` and `after` trees.
pub fn targets(
    changed: &attestmr_analysis::diff::ChangedLines,
    before: &Path,
    after: &Path,
) -> Vec<GoTarget> {
    let mut out = Vec::new();
    for (file, lines) in &changed.touched() {
        if !file.ends_with(".go") || file.ends_with("_test.go") {
            continue;
        }
        let (Ok(a), Ok(b)) = (
            std::fs::read_to_string(after.join(file)),
            std::fs::read_to_string(before.join(file)),
        ) else {
            continue;
        };
        let dir = file.rsplit_once('/').map(|(d, _)| d).unwrap_or("");
        let old: BTreeSet<String> = functions(&b, &package_types(&package_sources(before, dir)))
            .into_iter()
            .map(|f| f.0)
            .collect();
        let types = package_types(&package_sources(after, dir));
        for (name, start, end, sig) in functions(&a, &types) {
            if old.contains(&name)
                && name != "main"
                && name != "init"
                && lines.iter().any(|l| (start..=end).contains(l))
            {
                out.push(GoTarget {
                    file: file.clone(),
                    function: name,
                    sig,
                });
            }
        }
    }
    out
}

/// Writes the harness next to `t`'s file in `root` and returns the shell
/// command that runs `test` (TestAttestmrEquiv or TestAttestmrPerf).
pub fn prepare(
    root: &Path,
    side: &str,
    t: &GoTarget,
    sig: &GoSig,
    test: &str,
) -> std::io::Result<Option<String>> {
    let src = std::fs::read_to_string(root.join(side).join(&t.file))?;
    let Some(pkg) = package_of(&src) else {
        return Ok(None);
    };
    let dir = t.file.rsplit_once('/').map(|(d, _)| d).unwrap_or(".");
    std::fs::write(
        root.join(side).join(dir).join(HARNESS_FILE),
        harness(&pkg, &t.function, sig),
    )?;
    Ok(Some(format!(
        "(cd /work/{side}/{dir} && go test -count=1 -run '^{test}$' . >/dev/null)"
    )))
}

fn remove_harness(root: &Path, t: &GoTarget) {
    let dir = t.file.rsplit_once('/').map(|(d, _)| d).unwrap_or(".");
    for side in ["before", "after"] {
        let _ = std::fs::remove_file(root.join(side).join(dir).join(HARNESS_FILE));
    }
}

fn sandbox_spec(
    dir: &Path,
    cmd: String,
    network: attestmr_sandbox::Network,
    config: &attestmr_core::config::SandboxConfig,
) -> attestmr_sandbox::SandboxSpec {
    use attestmr_core::config::Language;
    attestmr_sandbox::SandboxSpec {
        image: config
            .images
            .get(&Language::Go)
            .cloned()
            .unwrap_or_default(),
        command: vec!["sh".into(), "-c".into(), cmd],
        workdir: dir.to_path_buf(),
        env: attestmr_core::languages::sandbox_env(&[Language::Go]),
        network,
        limits: attestmr_sandbox::Limits::from_config(config),
        output_limit: config.output_limit_bytes,
        mounts: vec![],
        docker: None,
    }
}

/// Downloads modules for both trees into the shared cache, with registry
/// access only; everything after runs with the network off.
async fn download(
    root: &Path,
    sandbox: &dyn attestmr_sandbox::Sandbox,
    config: &attestmr_core::config::SandboxConfig,
) -> Result<(), crate::QualityError> {
    let mut cmd = Vec::new();
    for side in ["before", "after"] {
        if root.join(side).join("go.mod").is_file() {
            cmd.push(format!("(cd /work/{side} && go mod download)"));
        }
    }
    if !cmd.is_empty() {
        sandbox
            .run(&sandbox_spec(
                root,
                cmd.join("; "),
                attestmr_sandbox::Network::Registries(config.registries.clone()),
                config,
            ))
            .await?;
    }
    Ok(())
}

/// The refactor check for Go: each changed function's results on the same
/// inputs, old against new.
pub async fn check(
    changed: &attestmr_analysis::diff::ChangedLines,
    root: &Path,
    sandbox: &dyn attestmr_sandbox::Sandbox,
    config: &attestmr_core::config::SandboxConfig,
    count: usize,
) -> Result<Vec<FunctionResult>, crate::QualityError> {
    let targets = targets(changed, &root.join("before"), &root.join("after"));
    let mut results = Vec::new();
    if targets.is_empty() {
        return Ok(results);
    }
    download(root, sandbox, config).await?;
    for t in targets {
        let Some(sig) = t.sig.clone() else {
            results.push(FunctionResult {
                file: t.file,
                function: t.function,
                verdict: Verdict::Skipped {
                    reason:
                        "a parameter type has no input generator (structs, pointers, interfaces)"
                            .into(),
                },
            });
            continue;
        };
        let gens: Vec<Gen> = sig.gens();
        let seed = t.function.bytes().fold(0xcbf2_9ce4_8422_2325u64, |h, b| {
            (h ^ u64::from(b)).wrapping_mul(0x100_0000_01b3)
        });
        let ins = inputs(&gens, count, seed);
        std::fs::write(
            root.join(".pg-equiv-in.json"),
            serde_json::to_string(&ins).unwrap_or_default(),
        )?;
        let mut outputs: Vec<Vec<Vec<Value>>> = Vec::new();
        for side in ["before", "after"] {
            let out = root.join(format!(".pg-equiv-{side}.json"));
            let _ = std::fs::remove_file(&out);
            if let Some(cmd) = prepare(root, side, &t, &sig, "TestAttestmrEquiv")? {
                let cmd = format!("export ATTESTMR_IN=/work/.pg-equiv-in.json ATTESTMR_OUT=/work/.pg-equiv-{side}.json; {cmd}");
                sandbox
                    .run(&sandbox_spec(
                        root,
                        cmd,
                        attestmr_sandbox::Network::Off,
                        config,
                    ))
                    .await?;
            }
            outputs.push(
                std::fs::read_to_string(&out)
                    .ok()
                    .and_then(|s| serde_json::from_str(&s).ok())
                    .unwrap_or_default(),
            );
        }
        remove_harness(root, &t);
        let verdict = if outputs[0].is_empty() {
            Verdict::Skipped {
                reason: "the function could not be built or called on the old code".into(),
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

/// Performance timing for Go: alternating runs of the old and new code.
pub async fn time(
    changed: &attestmr_analysis::diff::ChangedLines,
    root: &Path,
    sandbox: &dyn attestmr_sandbox::Sandbox,
    config: &attestmr_core::config::SandboxConfig,
    hot: &(dyn Fn(&str) -> bool + Sync),
) -> Result<Vec<crate::perf::PerfResult>, crate::QualityError> {
    let targets: Vec<GoTarget> = targets(changed, &root.join("before"), &root.join("after"))
        .into_iter()
        .filter(|t| hot(&t.file))
        .collect();
    let mut out = Vec::new();
    if targets.is_empty() {
        return Ok(out);
    }
    download(root, sandbox, config).await?;
    for t in targets {
        let Some(sig) = t.sig.clone() else { continue };
        let gens: Vec<Gen> = sig.gens();
        std::fs::write(
            root.join(".pg-perf-in.json"),
            serde_json::to_string(&inputs(&gens, 50, 1)).unwrap_or_default(),
        )?;
        let (Some(before), Some(after)) = (
            prepare(root, "before", &t, &sig, "TestAttestmrPerf")?,
            prepare(root, "after", &t, &sig, "TestAttestmrPerf")?,
        ) else {
            remove_harness(root, &t);
            continue;
        };
        // Build both first (go test caches the build), then alternate runs
        // in one sandbox so both versions see the same machine.
        let mut script = String::from("set -e\nexport ATTESTMR_IN=/work/.pg-perf-in.json\n");
        script.push_str(&format!("export ATTESTMR_OUT=/dev/null\n{before}\n{after}\nrm -f /work/.pg-before.times /work/.pg-after.times\n"));
        for _ in 0..crate::perf::ROUNDS {
            script.push_str(&format!("export ATTESTMR_OUT=/work/.pg-before.times\n{before}\nexport ATTESTMR_OUT=/work/.pg-after.times\n{after}\n"));
        }
        sandbox
            .run(&sandbox_spec(
                root,
                script,
                attestmr_sandbox::Network::Off,
                config,
            ))
            .await?;
        remove_harness(root, &t);
        let read = |side: &str| -> Vec<f64> {
            std::fs::read_to_string(root.join(format!(".pg-{side}.times")))
                .unwrap_or_default()
                .lines()
                .filter_map(|l| l.trim().parse().ok())
                .collect()
        };
        let (b, a) = (read("before"), read("after"));
        if b.len() == crate::perf::ROUNDS && a.len() == crate::perf::ROUNDS {
            out.push(crate::perf::judge(&t.file, &t.function, &b, &a));
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SRC: &str = "package cart\n\nimport \"errors\"\n\ntype Cents int\n\ntype Item struct {\n\tName  string `json:\"name\"`\n\tPrice Cents\n\tQty, Max int\n\tnote  string\n}\n\ntype Cart struct {\n\tItems []Item `json:\"items\"`\n\tCoupon *string\n}\n\nfunc Total(xs []int, discount float64) (float64, error) {\n\tif discount < 0 {\n\t\treturn 0, errors.New(\"negative\")\n\t}\n\tt := 0\n\tfor _, x := range xs {\n\t\tt += x\n\t}\n\treturn float64(t) * (1 - discount), nil\n}\n\nfunc join(a, b string) string { return a + b }\n\nfunc (c *Cart) Add(it Item) { c.Items = append(c.Items, it) }\n\nfunc Store(c *Cart) {}\n\nfunc Each(f func(int)) {}\n\nfunc Max[T int | float64](a, b T) T { return a }\n";

    #[test]
    fn signatures_ranges_and_types() {
        let types = package_types(&[SRC.to_owned()]);
        assert_eq!(types["Cents"], GoType::Named("int".into()));
        assert_eq!(
            types["Item"],
            GoType::Struct(vec![
                ("name".into(), "string".into()),
                ("Price".into(), "Cents".into()),
                ("Qty".into(), "int".into()),
                ("Max".into(), "int".into())
            ]),
            "json tags, grouped names, unexported fields left out"
        );
        let f = functions(SRC, &types);
        let names: Vec<&str> = f.iter().map(|x| x.0.as_str()).collect();
        assert_eq!(names, ["Total", "join", "Cart.Add", "Store", "Each", "Max"]);
        assert_eq!((f[0].1, f[0].2), (19, 28));
        let total = f[0].3.as_ref().unwrap();
        assert_eq!(total.params.len(), 2);
        assert_eq!(total.results, 2);
        assert_eq!(f[1].3.as_ref().unwrap().params.len(), 2, "a, b string");
        let add = f[2].3.as_ref().unwrap();
        assert_eq!(add.receiver.as_ref().map(|r| r.0.as_str()), Some("Cart"));
        assert!(matches!(add.params[0].1, Gen::Object(ref fields) if fields.len() == 4));
        assert!(
            matches!(f[3].3.as_ref().unwrap().params[0].1, Gen::Optional(_)),
            "*Cart"
        );
        assert!(f[4].3.is_none(), "function parameter");
        assert!(f[5].3.is_none(), "generic");
    }

    #[test]
    fn harness_calls_functions_and_methods() {
        let types = package_types(&[SRC.to_owned()]);
        let f = functions(SRC, &types);
        let h = harness("cart", "Total", f[0].3.as_ref().unwrap());
        assert!(h.starts_with("package cart\n"));
        assert!(
            h.contains("r0, r1 := Total(a0, a1)") && h.contains("_, _ = Total(a0, a1)"),
            "{h}"
        );
        let m = harness("cart", "Cart.Add", f[2].3.as_ref().unwrap());
        assert!(
            m.contains("var rcv Cart") && m.contains("json.Unmarshal(in[1], &a0)"),
            "{m}"
        );
        assert!(
            m.contains("rcv.Add(a0)\n\t\treturn attestmrShow(rcv)"),
            "{m}"
        );
    }
}
