//! Cost of the model calls a run still has to make, from what past runs on
//! this installation spent per requirement, or from token assumptions and
//! the price table when there is too little history.

use std::collections::BTreeMap;

use serde::Serialize;

use crate::{StepKind, Usd};

/// Runs needed before history replaces the token assumptions for a step.
pub const MIN_HISTORY: usize = 3;

/// What one finished run spent, per step.
#[derive(Debug, Clone)]
pub struct Sample {
    pub requirements: usize,
    pub by_step: BTreeMap<StepKind, Usd>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Basis {
    /// Median and highest cost per requirement over this many past runs.
    History { runs: usize },
    /// Token assumptions times the configured price.
    Assumed,
    /// No price for the model the step uses.
    Unknown,
}

#[derive(Debug, Clone, Serialize)]
pub struct StepEstimate {
    pub step: StepKind,
    pub expected: Usd,
    pub high: Usd,
    pub basis: Basis,
}

#[derive(Debug, Clone, Serialize)]
pub struct Estimate {
    pub requirements: usize,
    pub steps: Vec<StepEstimate>,
    pub expected: Usd,
    pub high: Usd,
    /// Some step uses a model with no price, so the totals are too low.
    pub incomplete: bool,
}

fn per_requirement(s: &Sample, step: StepKind) -> Option<f64> {
    let cost = s.by_step.get(&step)?;
    (s.requirements > 0).then(|| cost.dollars() / s.requirements as f64)
}

/// `assumed(step, requirements)` prices a step without history; `None` when
/// the step's model has no price.
pub fn estimate(
    remaining: &[StepKind],
    requirements: usize,
    history: &[Sample],
    assumed: impl Fn(StepKind, usize) -> Option<Usd>,
) -> Estimate {
    let n = requirements.max(1) as f64;
    let mut steps = Vec::new();
    for &step in remaining {
        let mut rates: Vec<f64> = history
            .iter()
            .filter_map(|s| per_requirement(s, step))
            .collect();
        let e = if rates.len() >= MIN_HISTORY {
            rates.sort_by(f64::total_cmp);
            let median = rates[rates.len() / 2];
            let max = rates[rates.len() - 1];
            StepEstimate {
                step,
                expected: Usd::from_dollars(median * n),
                high: Usd::from_dollars(max * n),
                basis: Basis::History { runs: rates.len() },
            }
        } else {
            match assumed(step, requirements.max(1)) {
                // Assumptions are rough; allow for twice as much.
                Some(c) => StepEstimate {
                    step,
                    expected: c,
                    high: c + c,
                    basis: Basis::Assumed,
                },
                None => StepEstimate {
                    step,
                    expected: Usd::ZERO,
                    high: Usd::ZERO,
                    basis: Basis::Unknown,
                },
            }
        };
        if e.basis != Basis::Unknown && e.high == Usd::ZERO {
            continue;
        }
        steps.push(e);
    }
    let expected = steps.iter().fold(Usd::ZERO, |a, s| a + s.expected);
    let high = steps.iter().fold(Usd::ZERO, |a, s| a + s.high);
    let incomplete = steps.iter().any(|s| s.basis == Basis::Unknown);
    Estimate {
        requirements,
        steps,
        expected,
        high,
        incomplete,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(reqs: usize, review: f64) -> Sample {
        Sample {
            requirements: reqs,
            by_step: [(StepKind::Review, Usd::from_dollars(review))].into(),
        }
    }

    #[test]
    fn history_scales_by_requirements_and_falls_back_to_assumptions() {
        let history = vec![sample(2, 1.0), sample(4, 4.0), sample(1, 0.4)];
        let e = estimate(
            &[StepKind::Review, StepKind::HiddenTests, StepKind::Ingest],
            10,
            &history,
            |step, n| match step {
                StepKind::HiddenTests => Some(Usd::from_dollars(0.1 * n as f64)),
                _ => None,
            },
        );
        let review = &e.steps[0];
        assert_eq!(review.basis, Basis::History { runs: 3 });
        // Per requirement: 0.4, 0.5, 1.0 -> median 0.5, max 1.0.
        assert_eq!(review.expected, Usd::from_dollars(5.0));
        assert_eq!(review.high, Usd::from_dollars(10.0));
        assert_eq!(e.steps[1].basis, Basis::Assumed);
        assert_eq!(e.steps[1].expected, Usd::from_dollars(1.0));
        assert_eq!(e.steps[2].basis, Basis::Unknown);
        assert!(e.incomplete);
        assert_eq!(e.expected, Usd::from_dollars(6.0));
    }

    #[test]
    fn too_little_history_uses_assumptions() {
        let e = estimate(&[StepKind::Review], 3, &[sample(1, 9.0)], |_, _| {
            Some(Usd::from_dollars(1.0))
        });
        assert_eq!(e.steps[0].basis, Basis::Assumed);
    }
}
