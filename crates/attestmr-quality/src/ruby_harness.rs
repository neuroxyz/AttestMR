//! Ruby for the refactor check and performance timing. Ruby has no type
//! declarations, so inputs come from the two conventions that state them:
//! YARD `@param name [Type]` comments and Sorbet `sig` blocks. Module and
//! class methods (`def self.x`) and top-level methods are called; instance
//! methods need an object and are left out.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::LazyLock;

use regex::Regex;
use serde_json::Value;

use crate::equivalence::{compare, inputs, FunctionResult, Gen, Verdict};

static DEF: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(r"(?m)^([ \t]*)def\s+(self\.)?([a-z_]\w*[?!]?)\s*(\(([^)]*)\))?").ok()
});
static CONTAINER: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"(?m)^([ \t]*)(module|class)\s+([A-Z][\w:]*)").ok());
static YARD: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(r"@param\s+(\w+)\s+\[([^\]]+)\]|@param\s+\[([^\]]+)\]\s+(\w+)").ok()
});
static SIG_PARAM: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(r"(\w+):\s*(T::\w+\[[^\]]*\](?:\[[^\]]*\])?|T\.nilable\([^)]*\)|[\w:]+)").ok()
});

/// A generator for a YARD or Sorbet type.
pub fn gen_for(ty: &str) -> Option<Gen> {
    let t = ty.trim();
    // YARD lists alternatives: `Integer, nil`.
    let parts: Vec<&str> = t
        .split(',')
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .collect();
    if parts.len() == 2 && parts.contains(&"nil") {
        let other = parts.iter().find(|p| **p != "nil")?;
        return gen_for(other).map(|g| Gen::Optional(Box::new(g)));
    }
    if let Some(inner) = t
        .strip_prefix("T.nilable(")
        .and_then(|r| r.strip_suffix(')'))
    {
        return gen_for(inner).map(|g| Gen::Optional(Box::new(g)));
    }
    for open in ["Array<", "T::Array["] {
        if let Some(inner) = t
            .strip_prefix(open)
            .and_then(|r| r.strip_suffix(['>', ']']))
        {
            return gen_for(inner).map(|g| Gen::List(Box::new(g)));
        }
    }
    if let Some(inner) = t.strip_prefix("Hash{").and_then(|r| r.strip_suffix('}')) {
        let (k, v) = inner.split_once("=>")?;
        return (k.trim() == "String")
            .then(|| gen_for(v))
            .flatten()
            .map(|g| Gen::Dict(Box::new(g)));
    }
    if let Some(inner) = t.strip_prefix("T::Hash[").and_then(|r| r.strip_suffix(']')) {
        let (k, v) = inner.split_once(',')?;
        return (k.trim() == "String")
            .then(|| gen_for(v))
            .flatten()
            .map(|g| Gen::Dict(Box::new(g)));
    }
    match t {
        "Integer" => Some(Gen::Int),
        "Float" | "Numeric" => Some(Gen::Float),
        "String" => Some(Gen::Str),
        "Boolean" | "T::Boolean" | "true, false" => Some(Gen::Bool),
        _ => None,
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct RubyFn {
    /// `Mod::Name.method` or `method` (top level).
    pub callable: String,
    pub receiver: Option<String>,
    pub name: String,
    pub start: u32,
    pub end: u32,
    pub params: Option<Vec<Gen>>,
}

/// The comments and `sig` block directly above `pos`.
fn preamble(src: &str, pos: usize) -> String {
    let mut out = Vec::new();
    // Inside a multi-line `sig do ... end`, read from the bottom up.
    let mut in_sig = false;
    for l in src[..pos].lines().rev() {
        let t = l.trim();
        if in_sig {
            out.push(t);
            in_sig = !t.starts_with("sig");
        } else if t == "end" {
            out.push(t);
            in_sig = true;
        } else if t.starts_with('#') || t.starts_with("sig") {
            out.push(t);
        } else {
            break;
        }
    }
    out.reverse();
    out.join("\n")
}

/// `Shop::Pricing` for a `def` at `indent` below `module Shop` and
/// `module Pricing`.
fn namespace(src: &str, pos: usize, indent: usize) -> Option<String> {
    let mut stack: Vec<(usize, String)> = Vec::new();
    for k in CONTAINER.as_ref()?.captures_iter(&src[..pos]) {
        let at = k[1].len();
        while stack.last().is_some_and(|(i, _)| *i >= at) {
            stack.pop();
        }
        stack.push((at, k[3].to_owned()));
    }
    stack.retain(|(i, _)| *i < indent);
    (!stack.is_empty()).then(|| {
        stack
            .into_iter()
            .map(|(_, n)| n)
            .collect::<Vec<_>>()
            .join("::")
    })
}

/// Indentation-based end of a `def`: the first `end` at the same indent.
fn def_end(src: &str, start_line: usize, indent: &str) -> u32 {
    for (i, l) in src.lines().enumerate().skip(start_line) {
        if l.starts_with(indent)
            && l[indent.len()..].starts_with("end")
            && !l[indent.len()..].starts_with("end_")
        {
            return i as u32 + 1;
        }
    }
    start_line as u32
}

pub fn functions(src: &str) -> Vec<RubyFn> {
    let Some(re) = DEF.as_ref() else {
        return Vec::new();
    };
    let line_of = |pos: usize| src[..pos].matches('\n').count() + 1;
    let mut out = Vec::new();
    for c in re.captures_iter(src) {
        let (Some(all), Some(name)) = (c.get(0), c.get(3)) else {
            continue;
        };
        let indent = c.get(1).map_or("", |m| m.as_str());
        let singleton = c.get(2).is_some();
        let start = line_of(all.start());
        // One-line `def x = expr` (endless) ends on its own line.
        let rest_of_line = src[all.end()..].lines().next().unwrap_or("");
        let end = if rest_of_line.trim_start().starts_with('=') {
            start as u32
        } else {
            def_end(src, start, indent)
        };
        let receiver = namespace(src, all.start(), indent.len());
        let callable_from_outside = singleton || indent.is_empty();
        let callable = match (&receiver, singleton) {
            (Some(r), true) => format!("{r}.{}", name.as_str()),
            _ => name.as_str().to_owned(),
        };
        let pre = preamble(src, all.start());
        let mut types: BTreeMap<String, String> = BTreeMap::new();
        for y in YARD
            .as_ref()
            .into_iter()
            .flat_map(|r| r.captures_iter(&pre))
        {
            match (y.get(1), y.get(2), y.get(3), y.get(4)) {
                (Some(n), Some(t), _, _) | (_, _, Some(t), Some(n)) => {
                    types.insert(n.as_str().to_owned(), t.as_str().to_owned());
                }
                _ => {}
            }
        }
        if let Some(params_at) = pre.find("params(") {
            for s in SIG_PARAM
                .as_ref()
                .into_iter()
                .flat_map(|r| r.captures_iter(&pre[params_at + 7..]))
            {
                types.insert(s[1].to_owned(), s[2].to_owned());
            }
        }
        let names: Vec<String> = c
            .get(5)
            .map(|m| m.as_str())
            .unwrap_or("")
            .split(',')
            .map(|p| p.trim().to_owned())
            .filter(|p| !p.is_empty())
            .collect();
        // Keyword, splat, block and defaulted parameters need more than
        // positional values.
        let plain = names
            .iter()
            .all(|p| p.chars().all(|ch| ch.is_alphanumeric() || ch == '_'));
        let params = (callable_from_outside && plain && (receiver.is_some() || indent.is_empty()))
            .then(|| {
                names
                    .iter()
                    .map(|n| types.get(n).and_then(|t| gen_for(t)))
                    .collect::<Option<Vec<_>>>()
            })
            .flatten();
        out.push(RubyFn {
            callable,
            receiver: receiver.filter(|_| singleton),
            name: name.as_str().to_owned(),
            start: start as u32,
            end: end.max(start as u32),
            params,
        });
    }
    out
}

pub const HARNESS: &str = r#"require "json"
root, file, recv, meth, input, out, mode = ARGV
$LOAD_PATH.unshift(File.join(root, "lib"))
Dir.chdir(root)
begin
  require "bundler/setup" if File.exist?(File.join(root, "Gemfile.lock"))
rescue LoadError, StandardError
end
require File.join(root, file)
target = recv.empty? ? method(meth) : Object.const_get(recv).method(meth)
args = JSON.parse(File.read(input))
call = lambda do |a|
  begin
    { "ok" => target.call(*a).inspect }
  rescue Exception => e
    { "err" => e.class.name }
  end
end
if mode == "equiv"
  File.write(out, JSON.generate(args.map { |a| [call.(a), call.(a)] }))
else
  once = -> { args.each { |a| begin; target.call(*a); rescue Exception; end } }
  once.()
  n = 0
  start = Process.clock_gettime(Process::CLOCK_MONOTONIC)
  while Process.clock_gettime(Process::CLOCK_MONOTONIC) - start < 0.2
    once.()
    n += 1
  end
  File.open(out, "a") { |f| f.puts(((Process.clock_gettime(Process::CLOCK_MONOTONIC) - start) * 1000.0 / n).to_s) }
end
"#;

#[derive(Debug, Clone)]
pub struct RubyTarget {
    pub file: String,
    pub f: RubyFn,
}

pub fn targets(changed: &attestmr_analysis::diff::ChangedLines, root: &Path) -> Vec<RubyTarget> {
    let mut out = Vec::new();
    for (file, lines) in &changed.touched() {
        if !file.ends_with(".rb")
            || crate::step::is_test_path(file)
            || file.starts_with("spec/")
            || file.starts_with("vendor/")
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
                out.push(RubyTarget {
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
            .get(&Language::Ruby)
            .cloned()
            .unwrap_or_default(),
        command: vec!["sh".into(), "-c".into(), cmd],
        workdir: root.to_path_buf(),
        env: attestmr_core::languages::sandbox_env(&[Language::Ruby]),
        network,
        limits: attestmr_sandbox::Limits::from_config(config),
        output_limit: config.output_limit_bytes,
        mounts: vec![],
        docker: None,
    }
}

async fn bundle(
    root: &Path,
    sandbox: &dyn attestmr_sandbox::Sandbox,
    config: &attestmr_core::config::SandboxConfig,
) -> Result<(), crate::QualityError> {
    let mut cmd = Vec::new();
    for side in ["before", "after"] {
        if root.join(side).join("Gemfile").is_file() {
            cmd.push(format!("(cd /work/{side} && bundle install --quiet)"));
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

fn run(side: &str, t: &RubyTarget, input: &str, out: &str, mode: &str) -> String {
    let q = |s: &str| format!("'{}'", s.replace('\'', "'\\''"));
    format!(
        "ruby /work/.pg-rb.rb /work/{side} {} {} {} /work/{input} /work/{out} {mode}",
        q(&t.file),
        q(t.f.receiver.as_deref().unwrap_or("")),
        q(&t.f.name)
    )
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
    if targets.iter().any(|t| t.f.params.is_some()) {
        bundle(root, sandbox, config).await?;
    }
    std::fs::write(root.join(".pg-rb.rb"), HARNESS)?;
    for t in targets {
        let Some(params) = t.f.params.clone() else {
            results.push(FunctionResult {
                file: t.file,
                function: t.f.callable,
                verdict: Verdict::Skipped {
                    reason: "no YARD or Sorbet types for every parameter, keyword or default parameters, or an instance method".into(),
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
                    run(side, &t, ".pg-equiv-in.json", &out, "equiv"),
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
                reason: "the method could not be loaded or called on the old code".into(),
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
    let targets: Vec<RubyTarget> = targets(changed, root)
        .into_iter()
        .filter(|t| hot(&t.file) && t.f.params.is_some())
        .collect();
    let mut out = Vec::new();
    if targets.is_empty() {
        return Ok(out);
    }
    bundle(root, sandbox, config).await?;
    std::fs::write(root.join(".pg-rb.rb"), HARNESS)?;
    for t in targets {
        let Some(params) = t.f.params.clone() else {
            continue;
        };
        std::fs::write(
            root.join(".pg-perf-in.json"),
            serde_json::to_string(&inputs(&params, 50, 1)).unwrap_or_default(),
        )?;
        let mut s = String::from("rm -f /work/.pg-before.times /work/.pg-after.times\n");
        for _ in 0..crate::perf::ROUNDS {
            for side in ["before", "after"] {
                s.push_str(&run(
                    side,
                    &t,
                    ".pg-perf-in.json",
                    &format!(".pg-{side}.times"),
                    "perf",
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
            out.push(crate::perf::judge(&t.file, &t.f.callable, &b, &a));
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SRC: &str = r#"# frozen_string_literal: true

module Shop
  module Pricing
    # Sum of the items plus a fee.
    # @param items [Array<Integer>]
    # @param fee [Integer, nil]
    # @return [Integer]
    def self.total(items, fee)
      items.sum + (fee || 0)
    end

    sig { params(amount: Float, rates: T::Hash[String, Float]).returns(Float) }
    def self.convert(amount, rates)
      amount * rates.fetch("eur", 1.0)
    end

    def self.untyped(x)
      x
    end

    def instance(x)
      x
    end
  end
end
"#;

    #[test]
    fn typed_module_methods() {
        let f = functions(SRC);
        let names: Vec<&str> = f.iter().map(|x| x.callable.as_str()).collect();
        assert_eq!(
            names,
            [
                "Shop::Pricing.total",
                "Shop::Pricing.convert",
                "Shop::Pricing.untyped",
                "instance"
            ]
        );
        assert_eq!((f[0].start, f[0].end), (9, 11));
        assert_eq!(
            f[0].params,
            Some(vec![
                Gen::List(Box::new(Gen::Int)),
                Gen::Optional(Box::new(Gen::Int))
            ])
        );
        assert_eq!(
            f[1].params,
            Some(vec![Gen::Float, Gen::Dict(Box::new(Gen::Float))])
        );
        assert!(f[2].params.is_none(), "no types");
        assert!(f[3].params.is_none(), "instance method");
    }
}
