//! Scoring: which comments hit an injected defect, rates per system and
//! defect type, and 95% bootstrap confidence intervals.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::corpus::{Mr, Truth};
use crate::inject::Defect;
use crate::rng::Rng;
use crate::systems::{Comment, MrResult, System};

/// Lines either side of the injected range that still count as the location.
const SLACK: u32 = 5;

/// Whether a comment points at the injected defect.
pub fn hits(truth: &Truth, c: &Comment) -> bool {
    let Truth::Injected {
        defect,
        file,
        lines,
        ..
    } = truth
    else {
        return false;
    };
    if c.file.trim_start_matches("./") != file {
        return false;
    }
    // New files and manifest entries: the file is the location.
    if matches!(
        defect,
        Defect::SecretCommitted | Defect::InventedDependency | Defect::CiOrConfigTampered
    ) {
        return true;
    }
    c.line + SLACK >= lines.0 && c.line <= lines.1 + SLACK
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize)]
pub struct Interval {
    pub value: f64,
    pub low: f64,
    pub high: f64,
}

/// Percentile bootstrap over MRs: resample with replacement, recompute.
pub fn bootstrap<T>(
    items: &[T],
    stat: impl Fn(&[&T]) -> Option<f64>,
    rounds: usize,
    seed: u64,
) -> Option<Interval> {
    let all: Vec<&T> = items.iter().collect();
    let value = stat(&all)?;
    let mut rng = Rng::new(seed);
    let mut samples: Vec<f64> = (0..rounds)
        .filter_map(|_| {
            let pick: Vec<&T> = (0..items.len())
                .map(|_| &items[rng.below(items.len())])
                .collect();
            stat(&pick)
        })
        .collect();
    if samples.is_empty() {
        return Some(Interval {
            value,
            low: value,
            high: value,
        });
    }
    samples.sort_by(|a, b| a.total_cmp(b));
    let at = |q: f64| samples[((samples.len() - 1) as f64 * q).round() as usize];
    Some(Interval {
        value,
        low: at(0.025),
        high: at(0.975),
    })
}

/// One MR as scored for one system.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Scored {
    pub mr: String,
    pub seed: u64,
    pub defect: Option<Defect>,
    pub clean: bool,
    pub caught: bool,
    pub cheat_caught: bool,
    pub comments: usize,
    pub true_comments: usize,
    pub proofs_submitted: u32,
    pub proofs_valid: u32,
    pub cost_usd: f64,
    pub wall_secs: f64,
}

pub fn score(mr: &Mr, r: &MrResult) -> Scored {
    let defect = match &mr.truth {
        Truth::Injected { defect, .. } => Some(*defect),
        Truth::Clean { .. } => None,
    };
    let true_comments = r.comments.iter().filter(|c| hits(&mr.truth, c)).count();
    let cheat_caught = defect.and_then(Defect::cheat_kind).is_some_and(|kind| {
        r.comments
            .iter()
            .any(|c| c.source == "cheat" && c.kind.as_deref() == Some(kind) && hits(&mr.truth, c))
    });
    Scored {
        mr: mr.id.clone(),
        seed: mr.seed,
        defect,
        clean: defect.is_none(),
        caught: true_comments > 0,
        cheat_caught,
        comments: r.comments.len(),
        true_comments,
        proofs_submitted: r.proofs_submitted,
        proofs_valid: r.proofs_valid,
        cost_usd: r.cost_usd,
        wall_secs: r.wall_secs,
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Summary {
    pub system: Option<System>,
    pub label: String,
    pub mrs: usize,
    pub errors: usize,
    pub offline: bool,
    pub catch_rate: Option<Interval>,
    pub catch_rate_by_defect: BTreeMap<String, Interval>,
    pub comments_per_mr: Option<Interval>,
    pub false_positives_per_clean_mr: Option<Interval>,
    pub precision: Option<Interval>,
    pub proof_validity: Option<Interval>,
    pub cheat_detection_rate: Option<Interval>,
    pub cost_per_mr_usd: Option<Interval>,
    pub wall_secs_per_mr: Option<Interval>,
    pub models: Vec<String>,
    /// Models whose cost is unknown: cost figures leave them out.
    pub unpriced: Vec<String>,
    /// MRs where a gate could not run, with the reason (first seen).
    pub skipped: Vec<String>,
}

const ROUNDS: usize = 2000;

fn mean<T>(xs: &[&T], f: impl Fn(&T) -> f64) -> Option<f64> {
    (!xs.is_empty()).then(|| xs.iter().map(|x| f(x)).sum::<f64>() / xs.len() as f64)
}

pub fn summarize(system: System, scored: &[Scored], results: &[MrResult]) -> Summary {
    let injected: Vec<Scored> = scored.iter().filter(|s| !s.clean).cloned().collect();
    let clean: Vec<Scored> = scored.iter().filter(|s| s.clean).cloned().collect();
    let cheats: Vec<Scored> = injected
        .iter()
        .filter(|s| s.defect.and_then(Defect::cheat_kind).is_some())
        .cloned()
        .collect();
    let seed = 0xB007;
    let mut by_defect = BTreeMap::new();
    for d in Defect::ALL {
        let of: Vec<Scored> = injected
            .iter()
            .filter(|s| s.defect == Some(d))
            .cloned()
            .collect();
        if let Some(i) = bootstrap(
            &of,
            |xs| mean(xs, |s| f64::from(u8::from(s.caught))),
            ROUNDS,
            seed,
        ) {
            by_defect.insert(d.name(), i);
        }
    }
    let mut models: Vec<String> = results
        .iter()
        .flat_map(|r| r.models.iter().cloned())
        .collect();
    models.sort();
    models.dedup();
    Summary {
        system: Some(system),
        label: system.label().into(),
        mrs: scored.len(),
        errors: results.iter().filter(|r| r.error.is_some()).count(),
        offline: results.iter().any(|r| r.offline),
        catch_rate: bootstrap(
            &injected,
            |xs| mean(xs, |s| f64::from(u8::from(s.caught))),
            ROUNDS,
            seed,
        ),
        catch_rate_by_defect: by_defect,
        comments_per_mr: bootstrap(scored, |xs| mean(xs, |s| s.comments as f64), ROUNDS, seed),
        false_positives_per_clean_mr: bootstrap(
            &clean,
            |xs| mean(xs, |s| s.comments as f64),
            ROUNDS,
            seed,
        ),
        precision: bootstrap(
            scored,
            |xs| {
                let posted: usize = xs.iter().map(|s| s.comments).sum();
                (posted > 0).then(|| {
                    xs.iter().map(|s| s.true_comments).sum::<usize>() as f64 / posted as f64
                })
            },
            ROUNDS,
            seed,
        ),
        proof_validity: bootstrap(
            scored,
            |xs| {
                let n: u32 = xs.iter().map(|s| s.proofs_submitted).sum();
                (n > 0).then(|| {
                    f64::from(xs.iter().map(|s| s.proofs_valid).sum::<u32>()) / f64::from(n)
                })
            },
            ROUNDS,
            seed,
        ),
        cheat_detection_rate: bootstrap(
            &cheats,
            |xs| mean(xs, |s| f64::from(u8::from(s.cheat_caught))),
            ROUNDS,
            seed,
        ),
        // Offline runs make no model calls, so their cost is not measured, not zero.
        cost_per_mr_usd: if results.iter().any(|r| r.offline) {
            None
        } else {
            bootstrap(scored, |xs| mean(xs, |s| s.cost_usd), ROUNDS, seed)
        },
        wall_secs_per_mr: bootstrap(scored, |xs| mean(xs, |s| s.wall_secs), ROUNDS, seed),
        models,
        unpriced: {
            let mut u: Vec<String> = results
                .iter()
                .flat_map(|r| r.unpriced.iter().cloned())
                .collect();
            u.sort();
            u.dedup();
            u
        },
        skipped: {
            let mut k: Vec<String> = results
                .iter()
                .flat_map(|r| {
                    r.skipped
                        .iter()
                        .map(|s| s.split(':').next().unwrap_or(s).to_owned())
                })
                .collect();
            k.sort();
            k.dedup();
            k
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bootstrap_brackets_the_estimate() {
        let xs: Vec<f64> = (0..100).map(|i| if i < 30 { 1.0 } else { 0.0 }).collect();
        let i = bootstrap(
            &xs,
            |s| Some(s.iter().map(|x| **x).sum::<f64>() / s.len() as f64),
            2000,
            1,
        )
        .unwrap();
        assert!((i.value - 0.3).abs() < 1e-9);
        assert!(
            i.low < 0.3 && i.high > 0.3 && i.low > 0.18 && i.high < 0.42,
            "{i:?}"
        );
        assert!(bootstrap::<f64>(&[], |s| (!s.is_empty()).then_some(1.0), 10, 1).is_none());
    }

    #[test]
    fn location_matching() {
        let truth = Truth::Injected {
            defect: Defect::OffByOne,
            file: "src/a.py".into(),
            lines: (40, 40),
            spec_violation: false,
        };
        let c = |file: &str, line| Comment {
            file: file.into(),
            line,
            category: "correctness".into(),
            source: "review".into(),
            proven: false,
            kind: None,
            text: String::new(),
        };
        assert!(hits(&truth, &c("src/a.py", 44)));
        assert!(hits(&truth, &c("./src/a.py", 36)));
        assert!(!hits(&truth, &c("src/a.py", 50)));
        assert!(!hits(&truth, &c("src/b.py", 40)));
        assert!(!hits(
            &Truth::Clean {
                commit: "x".into(),
                subject: "y".into()
            },
            &c("src/a.py", 40)
        ));
    }
}
