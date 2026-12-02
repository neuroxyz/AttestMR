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

/// A function's parameters (Go type and generator) and result count.
#[derive(Debug, Clone, PartialEq)]
pub struct GoSig {
    pub params: Vec<(String, Gen)>,
    pub results: usize,
}

static FUNC: LazyLock<Option<Regex>> = LazyLock::new(|| {
    // Plain functions only: methods need a receiver value we cannot build.
    Regex::new(r"(?m)^func\s+([A-Za-z_]\w*)\s*(\[[^\]]*\])?\s*\(([^)]*)\)\s*([^{]*)\{").ok()
});

/// A generator for a Go type, if it is one we can fill.
pub fn gen_for(ty: &str) -> Option<Gen> {
    let t = ty.trim();
    if let Some(inner) = t.strip_prefix("[]") {
        return gen_for(inner).map(|g| Gen::List(Box::new(g)));
    }
    if let Some(rest) = t.strip_prefix("map[string]") {
        return gen_for(rest).map(|g| Gen::Dict(Box::new(g)));
    }
    match t {
        // Unsigned types are left out: generated inputs include negatives.
        "int" | "int64" | "int32" => Some(Gen::Int),
        "float64" | "float32" => Some(Gen::Float),
        "bool" => Some(Gen::Bool),
        "string" => Some(Gen::Str),
        _ => None,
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
pub fn functions(src: &str) -> Vec<(String, u32, u32, Option<GoSig>)> {
    let Some(re) = FUNC.as_ref() else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for c in re.captures_iter(src) {
        let (Some(all), Some(name)) = (c.get(0), c.get(1)) else {
            continue;
        };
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
        let sig = if c.get(2).is_some() {
            None
        } else {
            param_types(c.get(3).map_or("", |m| m.as_str())).and_then(|types| {
                let params: Option<Vec<(String, Gen)>> = types
                    .into_iter()
                    .map(|t| gen_for(&t).map(|g| (t, g)))
                    .collect();
                params.map(|params| GoSig {
                    params,
                    results: result_count(c.get(4).map_or("", |m| m.as_str())),
                })
            })
        };
        out.push((name.as_str().to_owned(), start, end.max(start), sig));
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
    for (i, (ty, _)) in sig.params.iter().enumerate() {
        decode.push_str(&format!(
            "\tvar a{i} {ty}\n\tif err := json.Unmarshal(in[{i}], &a{i}); err != nil {{\n\t\treturn nil, false\n\t}}\n"
        ));
        args.push(format!("a{i}"));
    }
    let args = args.join(", ");
    let results: Vec<String> = (0..sig.results).map(|i| format!("r{i}")).collect();
    let (shown, discarded) = if results.is_empty() {
        (
            format!("\t\t{function}({args})\n\t\treturn \"null\"\n"),
            format!("\t\t{function}({args})\n"),
        )
    } else {
        let blanks = vec!["_"; results.len()].join(", ");
        (
            format!(
                "\t\t{} := {function}({args})\n\t\treturn attestmrShow({})\n",
                results.join(", "),
                results.join(", ")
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
        n = sig.params.len()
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

/// Changed Go functions that exist in both the `before` and `after` trees.
pub fn targets(
    changed: &attestmr_analysis::diff::ChangedLines,
    before: &Path,
    after: &Path,
) -> Vec<GoTarget> {
    let mut out = Vec::new();
    for (file, lines) in &changed.files {
        if !file.ends_with(".go") || file.ends_with("_test.go") {
            continue;
        }
        let (Ok(a), Ok(b)) = (
            std::fs::read_to_string(after.join(file)),
            std::fs::read_to_string(before.join(file)),
        ) else {
            continue;
        };
        let old: BTreeSet<String> = functions(&b).into_iter().map(|f| f.0).collect();
        for (name, start, end, sig) in functions(&a) {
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
        let gens: Vec<Gen> = sig.params.iter().map(|(_, g)| g.clone()).collect();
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
        let gens: Vec<Gen> = sig.params.iter().map(|(_, g)| g.clone()).collect();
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

    const SRC: &str = "package cart\n\nimport \"errors\"\n\nfunc Total(xs []int, discount float64) (float64, error) {\n\tif discount < 0 {\n\t\treturn 0, errors.New(\"negative\")\n\t}\n\tt := 0\n\tfor _, x := range xs {\n\t\tt += x\n\t}\n\treturn float64(t) * (1 - discount), nil\n}\n\nfunc join(a, b string) string { return a + b }\n\nfunc (c *Cart) Add(x int) {}\n\nfunc Store(c *Cart) {}\n";

    #[test]
    fn signatures_and_ranges() {
        let f = functions(SRC);
        let names: Vec<&str> = f.iter().map(|x| x.0.as_str()).collect();
        assert_eq!(names, ["Total", "join", "Store"], "methods are skipped");
        assert_eq!((f[0].1, f[0].2), (5, 14));
        let total = f[0].3.as_ref().unwrap();
        assert_eq!(
            total
                .params
                .iter()
                .map(|p| p.0.as_str())
                .collect::<Vec<_>>(),
            ["[]int", "float64"]
        );
        assert_eq!(total.results, 2);
        let join = f[1].3.as_ref().unwrap();
        assert_eq!(join.params.len(), 2, "a, b string");
        assert_eq!(join.results, 1);
        assert!(f[2].3.is_none(), "pointer parameter");
    }

    #[test]
    fn harness_calls_the_function() {
        let sig = functions(SRC)[0].3.clone().unwrap();
        let h = harness("cart", "Total", &sig);
        assert!(h.starts_with("package cart\n"));
        assert!(
            h.contains("r0, r1 := Total(a0, a1)") && h.contains("_, _ = Total(a0, a1)"),
            "{h}"
        );
        assert!(h.contains("var a0 []int") && h.contains("var a1 float64"));
    }
}
