//! Coverage of changed lines. Reads coverage.py JSON, Istanbul/c8
//! `coverage-final.json` and `cargo llvm-cov --json` exports.

use std::collections::{BTreeMap, BTreeSet};

use attestmr_analysis::diff::ChangedLines;
use serde::{Deserialize, Serialize};
use serde_json::Value;

pub use attestmr_core::config::CoverageFormat;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileCoverage {
    pub executable: BTreeSet<u32>,
    pub covered: BTreeSet<u32>,
}

/// Coverage by repository-relative path.
pub type CoverageMap = BTreeMap<String, FileCoverage>;

/// Paths in reports are absolute inside the container; make them repository-relative.
fn normalise(path: &str) -> String {
    path.strip_prefix("/work/")
        .or_else(|| path.strip_prefix("./"))
        .unwrap_or(path)
        .to_owned()
}

fn lines(v: Option<&Value>) -> BTreeSet<u32> {
    v.and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(|n| n.as_u64().and_then(|n| u32::try_from(n).ok()))
                .collect()
        })
        .unwrap_or_default()
}

pub fn parse(format: CoverageFormat, json: &str) -> Result<CoverageMap, String> {
    let v: Value =
        serde_json::from_str(json).map_err(|e| format!("coverage report is not JSON: {e}"))?;
    let mut map = CoverageMap::new();
    match format {
        CoverageFormat::CoveragePy => {
            let files = v
                .get("files")
                .and_then(Value::as_object)
                .ok_or("coverage.py report has no files")?;
            for (path, f) in files {
                let covered = lines(f.get("executed_lines"));
                let mut executable = lines(f.get("missing_lines"));
                executable.extend(covered.iter().copied());
                map.insert(
                    normalise(path),
                    FileCoverage {
                        executable,
                        covered,
                    },
                );
            }
        }
        CoverageFormat::Istanbul => {
            let files = v.as_object().ok_or("Istanbul report is not an object")?;
            for (key, f) in files {
                let path = f.get("path").and_then(Value::as_str).unwrap_or(key);
                let mut fc = FileCoverage::default();
                let counts = f.get("s").and_then(Value::as_object);
                if let Some(statements) = f.get("statementMap").and_then(Value::as_object) {
                    for (id, loc) in statements {
                        let Some(line) = loc
                            .pointer("/start/line")
                            .and_then(Value::as_u64)
                            .and_then(|n| u32::try_from(n).ok())
                        else {
                            continue;
                        };
                        fc.executable.insert(line);
                        if counts
                            .and_then(|c| c.get(id))
                            .and_then(Value::as_u64)
                            .unwrap_or(0)
                            > 0
                        {
                            fc.covered.insert(line);
                        }
                    }
                }
                map.insert(normalise(path), fc);
            }
        }
        CoverageFormat::LlvmCov => {
            // Segments are [line, col, count, has_count, is_region_entry, is_gap].
            // A line counts as executable where a counted region starts, and as
            // covered where such a region ran: close to llvm-cov's line view.
            let files = v
                .pointer("/data/0/files")
                .and_then(Value::as_array)
                .ok_or("llvm-cov export has no files")?;
            for f in files {
                let Some(path) = f.get("filename").and_then(Value::as_str) else {
                    continue;
                };
                let mut fc = FileCoverage::default();
                for seg in f
                    .get("segments")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                {
                    let s = seg.as_array().cloned().unwrap_or_default();
                    let line = s
                        .first()
                        .and_then(Value::as_u64)
                        .and_then(|n| u32::try_from(n).ok());
                    let count = s.get(2).and_then(Value::as_u64).unwrap_or(0);
                    let has_count = s.get(3).and_then(Value::as_bool).unwrap_or(false);
                    let gap = s.get(5).and_then(Value::as_bool).unwrap_or(false);
                    if let (Some(line), true, false) = (line, has_count, gap) {
                        fc.executable.insert(line);
                        if count > 0 {
                            fc.covered.insert(line);
                        }
                    }
                }
                map.insert(normalise(path), fc);
            }
        }
    }
    Ok(map)
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ChangedCoverage {
    /// Changed lines that are executable according to the report.
    pub total: usize,
    pub covered: usize,
    pub uncovered: BTreeMap<String, Vec<u32>>,
}

impl ChangedCoverage {
    /// 1.0 when no changed line is executable (nothing to cover).
    pub fn ratio(&self) -> f64 {
        if self.total == 0 {
            1.0
        } else {
            self.covered as f64 / self.total as f64
        }
    }
}

/// Coverage restricted to changed, executable, non-test lines.
pub fn changed_coverage(
    map: &CoverageMap,
    changed: &ChangedLines,
    is_test: impl Fn(&str) -> bool,
) -> ChangedCoverage {
    let mut out = ChangedCoverage::default();
    for (file, lines) in &changed.files {
        if is_test(file) {
            continue;
        }
        let Some(fc) = map.get(file) else { continue };
        for l in lines.iter().filter(|l| fc.executable.contains(l)) {
            out.total += 1;
            if fc.covered.contains(l) {
                out.covered += 1;
            } else {
                out.uncovered.entry(file.clone()).or_default().push(*l);
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn changed(file: &str, lines: &[u32]) -> ChangedLines {
        let mut c = ChangedLines::default();
        c.files.insert(file.into(), lines.iter().copied().collect());
        c
    }

    #[test]
    fn coverage_py() {
        let json = r#"{"files": {"src/app.py": {"executed_lines": [1, 2, 4], "missing_lines": [5, 6], "excluded_lines": []}}}"#;
        let map = parse(CoverageFormat::CoveragePy, json).unwrap();
        let c = changed_coverage(&map, &changed("src/app.py", &[2, 3, 5, 6]), |_| false);
        assert_eq!((c.covered, c.total), (1, 3), "line 3 is not executable");
        assert_eq!(c.uncovered["src/app.py"], vec![5, 6]);
    }

    #[test]
    fn istanbul() {
        let json = r#"{"/work/src/a.ts": {"path": "/work/src/a.ts",
            "statementMap": {"0": {"start": {"line": 3, "column": 0}, "end": {"line": 3, "column": 9}}, "1": {"start": {"line": 7, "column": 2}, "end": {"line": 7, "column": 9}}},
            "s": {"0": 4, "1": 0}}}"#;
        let map = parse(CoverageFormat::Istanbul, json).unwrap();
        assert_eq!(map["src/a.ts"].covered, BTreeSet::from([3]));
        assert_eq!(map["src/a.ts"].executable, BTreeSet::from([3, 7]));
    }

    #[test]
    fn llvm_cov() {
        let json = r#"{"data": [{"files": [{"filename": "/work/src/lib.rs", "segments": [[2, 1, 5, true, true, false], [4, 5, 0, true, true, false], [6, 1, 0, true, false, true], [8, 1, 0, false, false, false]]}]}]}"#;
        let map = parse(CoverageFormat::LlvmCov, json).unwrap();
        assert_eq!(map["src/lib.rs"].executable, BTreeSet::from([2, 4]));
        assert_eq!(map["src/lib.rs"].covered, BTreeSet::from([2]));
    }

    #[test]
    fn test_files_and_unknown_files_are_ignored() {
        let map = parse(
            CoverageFormat::CoveragePy,
            r#"{"files": {"tests/test_a.py": {"executed_lines": [1], "missing_lines": [2]}}}"#,
        )
        .unwrap();
        let c = changed_coverage(&map, &changed("tests/test_a.py", &[2]), |f| {
            f.starts_with("tests/")
        });
        assert_eq!(c.total, 0);
        assert_eq!(c.ratio(), 1.0);
    }
}
