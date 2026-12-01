//! Precision of posted findings: accepted / (accepted + dismissed), with
//! Wilson score intervals so small samples are not over-read.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::verdict::{Verdict, VerdictRecord};

/// 95% two-sided.
const Z: f64 = 1.959_963_984_540_054;

/// Wilson score interval for `successes` out of `n`; (0, 1) when n is 0.
pub fn wilson(successes: u32, n: u32) -> (f64, f64) {
    if n == 0 {
        return (0.0, 1.0);
    }
    let n_f = f64::from(n);
    let p = f64::from(successes) / n_f;
    let z2 = Z * Z;
    let denom = 1.0 + z2 / n_f;
    let centre = (p + z2 / (2.0 * n_f)) / denom;
    let half = Z * ((p * (1.0 - p) / n_f) + z2 / (4.0 * n_f * n_f)).sqrt() / denom;
    ((centre - half).max(0.0), (centre + half).min(1.0))
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct CellKey {
    pub category: String,
    pub tier: String,
    pub model: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Cell {
    #[serde(flatten)]
    pub key: CellKey,
    pub accepted: u32,
    pub dismissed: u32,
    pub ignored: u32,
    pub precision: Option<f64>,
    pub low: f64,
    pub high: f64,
    /// Fewer decided verdicts than the configured minimum; not used for policy.
    pub insufficient: bool,
}

impl Cell {
    pub fn decided(&self) -> u32 {
        self.accepted + self.dismissed
    }
}

/// Counts for any grouping of verdicts.
pub fn cell(key: CellKey, verdicts: &[&VerdictRecord], min_verdicts: u32) -> Cell {
    let count = |v: Verdict| {
        u32::try_from(verdicts.iter().filter(|r| r.verdict == v).count()).unwrap_or(u32::MAX)
    };
    let (accepted, dismissed, ignored) = (
        count(Verdict::Accepted),
        count(Verdict::Dismissed),
        count(Verdict::Ignored),
    );
    let n = accepted + dismissed;
    let (low, high) = wilson(accepted, n);
    Cell {
        key,
        accepted,
        dismissed,
        ignored,
        precision: (n > 0).then(|| f64::from(accepted) / f64::from(n)),
        low,
        high,
        insufficient: n < min_verdicts,
    }
}

/// One cell per category x tier x model.
pub fn by_cell(verdicts: &[VerdictRecord], min_verdicts: u32) -> Vec<Cell> {
    let mut groups: BTreeMap<CellKey, Vec<&VerdictRecord>> = BTreeMap::new();
    for v in verdicts {
        let key = CellKey {
            category: v.posted.category.clone(),
            tier: v.posted.tier.clone(),
            model: v.posted.model.clone(),
        };
        groups.entry(key).or_default().push(v);
    }
    groups
        .into_iter()
        .map(|(k, v)| cell(k, &v, min_verdicts))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wilson_matches_reference_values() {
        // 8 of 10: the standard Wilson interval is about (0.490, 0.943).
        let (lo, hi) = wilson(8, 10);
        assert!(
            (lo - 0.4902).abs() < 1e-3 && (hi - 0.9433).abs() < 1e-3,
            "{lo} {hi}"
        );
        let (lo, hi) = wilson(0, 10);
        assert!(lo == 0.0 && (hi - 0.2775).abs() < 1e-3, "{hi}");
        assert_eq!(wilson(0, 0), (0.0, 1.0));
        let (lo, hi) = wilson(50, 100);
        assert!((lo - 0.4038).abs() < 1e-3 && (hi - 0.5962).abs() < 1e-3);
    }
}
