//! Mutation testing restricted to changed lines: cosmic-ray (Python),
//! StrykerJS (TypeScript/JavaScript) and cargo-mutants (Rust). Each tool's
//! documented output is parsed into one report.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::LazyLock;

use attestmr_analysis::diff::ChangedLines;
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MutationTool {
    CosmicRay,
    Stryker,
    CargoMutants,
    /// AttestMR's own operator flips, for languages without a dedicated tool.
    Builtin,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MutantStatus {
    Killed,
    Survived,
    Timeout,
    NoCoverage,
    /// Did not compile or could not run; excluded from the score.
    Invalid,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Mutant {
    pub file: String,
    pub line: Option<u32>,
    pub description: String,
    pub status: MutantStatus,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Score {
    pub detected: usize,
    pub undetected: usize,
}

impl Score {
    /// Detected share of valid mutants; None when there were none.
    pub fn ratio(&self) -> Option<f64> {
        let total = self.detected + self.undetected;
        (total > 0).then(|| self.detected as f64 / total as f64)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MutationReport {
    pub tool: MutationTool,
    pub mutants: Vec<Mutant>,
    /// Only part of the changed lines were mutated.
    pub sampled: Option<String>,
    pub timed_out: bool,
}

impl MutationReport {
    fn score_of<'a>(mutants: impl Iterator<Item = &'a Mutant>) -> Score {
        let mut s = Score::default();
        for m in mutants {
            match m.status {
                // A timeout means the tests did notice something was wrong.
                MutantStatus::Killed | MutantStatus::Timeout => s.detected += 1,
                MutantStatus::Survived | MutantStatus::NoCoverage => s.undetected += 1,
                MutantStatus::Invalid => {}
            }
        }
        s
    }

    pub fn score(&self) -> Score {
        Self::score_of(self.mutants.iter())
    }

    pub fn by_file(&self) -> BTreeMap<String, Score> {
        let files: BTreeSet<&str> = self.mutants.iter().map(|m| m.file.as_str()).collect();
        files
            .into_iter()
            .map(|f| {
                (
                    f.to_owned(),
                    Self::score_of(self.mutants.iter().filter(|m| m.file == f)),
                )
            })
            .collect()
    }

    /// Concrete "the tests do not catch this" evidence.
    pub fn surviving(&self) -> Vec<&Mutant> {
        self.mutants
            .iter()
            .filter(|m| matches!(m.status, MutantStatus::Survived | MutantStatus::NoCoverage))
            .collect()
    }

    /// Keeps only mutants on changed lines (tools that mutate whole files).
    pub fn restrict_to(&mut self, changed: &ChangedLines) {
        self.mutants.retain(|m| match m.line {
            Some(l) => changed.files.get(&m.file).is_some_and(|s| s.contains(&l)),
            None => changed.files.contains_key(&m.file),
        });
    }
}

// ---------- StrykerJS: mutation-testing-report-schema JSON ----------

pub fn parse_stryker(json: &str) -> Result<Vec<Mutant>, String> {
    let v: Value =
        serde_json::from_str(json).map_err(|e| format!("Stryker report is not JSON: {e}"))?;
    let files = v
        .get("files")
        .and_then(Value::as_object)
        .ok_or("Stryker report has no files")?;
    let mut out = Vec::new();
    for (path, f) in files {
        for m in f
            .get("mutants")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            let status = match m.get("status").and_then(Value::as_str).unwrap_or("") {
                "Killed" => MutantStatus::Killed,
                "Survived" => MutantStatus::Survived,
                "Timeout" => MutantStatus::Timeout,
                "NoCoverage" => MutantStatus::NoCoverage,
                _ => MutantStatus::Invalid,
            };
            let name = m
                .get("mutatorName")
                .and_then(Value::as_str)
                .unwrap_or("mutation");
            let replacement = m
                .get("replacement")
                .and_then(Value::as_str)
                .map(|r| format!(" → `{r}`"))
                .unwrap_or_default();
            out.push(Mutant {
                file: path.trim_start_matches("./").to_owned(),
                line: m
                    .pointer("/location/start/line")
                    .and_then(Value::as_u64)
                    .and_then(|l| u32::try_from(l).ok()),
                description: format!("{name}{replacement}"),
                status,
            });
        }
    }
    Ok(out)
}

// ---------- cargo-mutants: mutants.out/{caught,missed,timeout,unviable}.txt ----------

static LOCATED: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(r"^(?P<file>[^:\s]+):(?P<line>\d+)(?::\d+)?:\s*(?P<desc>.*)$").ok()
});

fn located(line: &str) -> (String, Option<u32>, String) {
    match LOCATED.as_ref().and_then(|re| re.captures(line)) {
        Some(c) => (
            c["file"].to_owned(),
            c["line"].parse().ok(),
            c["desc"].to_owned(),
        ),
        None => (String::new(), None, line.to_owned()),
    }
}

/// `files` maps outcome file names (`caught.txt`, ...) to their content.
pub fn parse_cargo_mutants(files: &BTreeMap<String, String>) -> Vec<Mutant> {
    let mut out = Vec::new();
    for (name, status) in [
        ("caught.txt", MutantStatus::Killed),
        ("missed.txt", MutantStatus::Survived),
        ("timeout.txt", MutantStatus::Timeout),
        ("unviable.txt", MutantStatus::Invalid),
    ] {
        for line in files
            .get(name)
            .map(String::as_str)
            .unwrap_or("")
            .lines()
            .filter(|l| !l.trim().is_empty())
        {
            let (file, line_no, description) = located(line.trim());
            out.push(Mutant {
                file,
                line: line_no,
                description,
                status,
            });
        }
    }
    out
}

// ---------- cosmic-ray: `cr-report --show-diff` text ----------

pub fn parse_cosmic_ray(report: &str) -> Vec<Mutant> {
    let mut out = Vec::new();
    for block in report.split("[job-id]").skip(1) {
        let mut lines = block.lines().map(str::trim).filter(|l| !l.is_empty());
        let _job = lines.next();
        let Some(header) = lines.next() else { continue };
        // "<module path> core/<Operator> <occurrence>"
        let mut parts = header.split_whitespace();
        let module = parts.next().unwrap_or("").to_owned();
        let operator = parts.next().unwrap_or("").to_owned();
        let outcome_line = block
            .lines()
            .find(|l| l.contains("test outcome:"))
            .unwrap_or("");
        let status = match outcome_line.rsplit("test outcome:").next().map(str::trim) {
            Some("killed") => MutantStatus::Killed,
            Some("survived") => MutantStatus::Survived,
            Some("timeout") => MutantStatus::Timeout,
            _ if outcome_line.contains("worker outcome: timeout") => MutantStatus::Timeout,
            _ => MutantStatus::Invalid,
        };
        out.push(Mutant {
            file: module.trim_start_matches("./").to_owned(),
            line: diff_line(block),
            description: operator,
            status,
        });
    }
    out
}

/// First changed line of the first hunk in a block's diff.
fn diff_line(block: &str) -> Option<u32> {
    let mut current: Option<u32> = None;
    for l in block.lines() {
        if let Some(rest) = l.strip_prefix("@@ -") {
            current = rest.split([',', ' ']).next().and_then(|n| n.parse().ok());
            continue;
        }
        let Some(n) = current else { continue };
        if l.starts_with('-') || l.starts_with('+') {
            return Some(n);
        }
        if l.starts_with(' ') || l.is_empty() {
            current = Some(n + 1);
        }
    }
    None
}

// ---------- commands ----------

/// Evenly spaced, deterministic subset of changed lines when there are too many.
pub fn sample(changed: &ChangedLines, max_lines: usize) -> (ChangedLines, Option<String>) {
    let total = changed.total();
    if total <= max_lines || max_lines == 0 {
        return (changed.clone(), None);
    }
    let step = total.div_ceil(max_lines);
    let mut out = ChangedLines::default();
    let mut i = 0usize;
    for (file, lines) in &changed.files {
        for l in lines {
            if i.is_multiple_of(step) {
                out.files.entry(file.clone()).or_default().insert(*l);
            }
            i += 1;
        }
    }
    let kept = out.total();
    (
        out,
        Some(format!(
            "sampled {kept} of {total} changed lines (every {step}th) to fit the time box"
        )),
    )
}

/// Contiguous ranges of lines, for Stryker's `file:start-end` syntax.
fn ranges(lines: &BTreeSet<u32>) -> Vec<(u32, u32)> {
    let mut out: Vec<(u32, u32)> = Vec::new();
    for &l in lines {
        match out.last_mut() {
            Some((_, end)) if *end + 1 == l => *end = l,
            _ => out.push((l, l)),
        }
    }
    out
}

fn shell_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

pub const STRYKER_REPORT: &str = "reports/mutation/mutation.json";
pub const CARGO_OUT: &str = ".pg-mutants";
pub const COSMIC_REPORT: &str = ".pg-cr-report.txt";

pub fn stryker_command(
    changed: &ChangedLines,
    test_command: &str,
    is_source: impl Fn(&str) -> bool,
) -> Option<String> {
    let specs: Vec<String> = changed
        .files
        .iter()
        .filter(|(f, _)| {
            is_source(f)
                && [".ts", ".tsx", ".js", ".jsx", ".mjs", ".cjs"]
                    .iter()
                    .any(|e| f.ends_with(e))
        })
        .flat_map(|(f, lines)| {
            ranges(lines)
                .into_iter()
                .map(move |(a, b)| format!("{f}:{a}-{b}"))
        })
        .collect();
    if specs.is_empty() {
        return None;
    }
    Some(format!(
        "npx --no-install stryker run --mutate {} --reporters json --testRunner command --commandRunner.command {} --concurrency 2",
        shell_quote(&specs.join(",")),
        shell_quote(test_command)
    ))
}

/// `diff_file` holds the `git diff` of the change; `shard` samples 1/n of mutants.
pub fn cargo_mutants_command(
    diff_file: &str,
    timeout_secs: u64,
    shard: Option<(usize, usize)>,
) -> String {
    let mut cmd = format!("cargo mutants --in-diff {diff_file} --output {CARGO_OUT} --timeout {timeout_secs} --no-shuffle");
    if let Some((k, n)) = shard {
        cmd.push_str(&format!(" --shard {k}/{n}"));
    }
    cmd
}

/// Config for cosmic-ray over the changed Python files; results are later
/// restricted to changed lines.
pub fn cosmic_ray_config(files: &[String], test_command: &str, timeout_secs: u64) -> String {
    let paths: Vec<String> = files.iter().map(|f| format!("{f:?}")).collect();
    format!(
        "[cosmic-ray]\nmodule-path = [{}]\ntimeout = {timeout_secs}.0\nexcluded-modules = []\ntest-command = {test_command:?}\n\n[cosmic-ray.distributor]\nname = \"local\"\n",
        paths.join(", ")
    )
}

pub fn cosmic_ray_command(config: &str) -> String {
    format!(
        "cosmic-ray init {config} .pg-cr.sqlite --force && cosmic-ray exec {config} .pg-cr.sqlite; cr-report .pg-cr.sqlite --show-diff > {COSMIC_REPORT}"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn changed(entries: &[(&str, &[u32])]) -> ChangedLines {
        let mut c = ChangedLines::default();
        for (f, ls) in entries {
            c.files.insert((*f).into(), ls.iter().copied().collect());
        }
        c
    }

    #[test]
    fn stryker_report() {
        let json = include_str!("../tests/fixtures/mutation/stryker-mutation.json");
        let m = parse_stryker(json).unwrap();
        let report = MutationReport {
            tool: MutationTool::Stryker,
            mutants: m,
            sampled: None,
            timed_out: false,
        };
        assert_eq!(
            report.score(),
            Score {
                detected: 3,
                undetected: 2
            }
        );
        let surviving: Vec<(&str, Option<u32>)> = report
            .surviving()
            .iter()
            .map(|m| (m.file.as_str(), m.line))
            .collect();
        assert_eq!(
            surviving,
            vec![("src/cart.ts", Some(7)), ("src/cart.ts", Some(9))]
        );
        assert!(report.surviving()[0]
            .description
            .contains("ConditionalExpression"));
    }

    #[test]
    fn cargo_mutants_outcome_files() {
        let mut files = BTreeMap::new();
        files.insert(
            "caught.txt".into(),
            "src/lib.rs:3:5: replace add -> i32 with 0\nsrc/lib.rs:3:7: replace + with - in add\n"
                .into(),
        );
        files.insert(
            "missed.txt".into(),
            "src/lib.rs:8:9: replace is_even -> bool with true\n".into(),
        );
        files.insert(
            "timeout.txt".into(),
            "src/lib.rs:12:5: replace loop_count -> u32 with 1\n".into(),
        );
        files.insert(
            "unviable.txt".into(),
            "src/lib.rs:14:5: replace make -> Thing with Default::default()\n".into(),
        );
        let report = MutationReport {
            tool: MutationTool::CargoMutants,
            mutants: parse_cargo_mutants(&files),
            sampled: None,
            timed_out: false,
        };
        assert_eq!(
            report.score(),
            Score {
                detected: 3,
                undetected: 1
            }
        );
        let s = report.surviving();
        assert_eq!(
            (s[0].file.as_str(), s[0].line, s[0].description.as_str()),
            ("src/lib.rs", Some(8), "replace is_even -> bool with true")
        );
    }

    #[test]
    fn cosmic_ray_report_restricted_to_changed_lines() {
        let text = include_str!("../tests/fixtures/mutation/cr-report.txt");
        let mut report = MutationReport {
            tool: MutationTool::CosmicRay,
            mutants: parse_cosmic_ray(text),
            sampled: None,
            timed_out: false,
        };
        assert_eq!(report.mutants.len(), 3);
        assert_eq!(report.mutants[1].line, Some(5));
        report.restrict_to(&changed(&[("src/calc.py", &[4, 5])]));
        assert_eq!(
            report.mutants.len(),
            2,
            "the mutant on unchanged line 9 is dropped"
        );
        assert_eq!(
            report.score(),
            Score {
                detected: 1,
                undetected: 1
            }
        );
    }

    #[test]
    fn commands_and_sampling() {
        let c = changed(&[
            ("src/a.ts", &[3, 4, 5, 9]),
            ("src/a.test.ts", &[1]),
            ("README.md", &[1]),
        ]);
        let cmd = stryker_command(&c, "npm test", |f| !f.contains(".test.")).unwrap();
        assert_eq!(cmd, "npx --no-install stryker run --mutate 'src/a.ts:3-5,src/a.ts:9-9' --reporters json --testRunner command --commandRunner.command 'npm test' --concurrency 2");
        assert_eq!(cargo_mutants_command(".pg-diff.patch", 300, Some((0, 4))), "cargo mutants --in-diff .pg-diff.patch --output .pg-mutants --timeout 300 --no-shuffle --shard 0/4");
        let cfg = cosmic_ray_config(&["src/calc.py".into()], "python -m pytest -q", 30);
        assert!(
            cfg.contains("module-path = [\"src/calc.py\"]")
                && cfg.contains("test-command = \"python -m pytest -q\"")
        );

        let big = changed(&[("a.py", &(1..=100).collect::<Vec<u32>>())]);
        let (s, note) = sample(&big, 30);
        assert_eq!(s.total(), 25);
        assert!(note.unwrap().contains("sampled 25 of 100"));
        assert!(sample(&big, 500).1.is_none());
    }
}
