//! Policies learned from precision: what to mute and which reviewer to
//! prefer. PROVEN findings are never muted: a verified proof outranks any
//! statistic.

use std::collections::{BTreeMap, BTreeSet};

use attestmr_core::config::LearnPolicy;
use serde::{Deserialize, Serialize};

use crate::precision::{cell, CellKey};
use crate::verdict::VerdictRecord;

pub const POLICY_EVENT: &str = "learn.policy";

/// The only tier that can be muted.
const MUTABLE_TIER: &str = "AGREED";

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct LearnedPolicy {
    /// Categories whose AGREED findings are not posted inline.
    pub muted_categories: BTreeSet<String>,
    /// reviewer_a or reviewer_b, for single-reviewer medium-risk routes.
    pub preferred_reviewer: Option<String>,
    /// Why each decision was taken, for the report footer and event log.
    pub reasons: Vec<String>,
}

impl LearnedPolicy {
    pub fn is_empty(&self) -> bool {
        self.muted_categories.is_empty() && self.preferred_reviewer.is_none()
    }

    /// Whether a finding of this tier and category is muted.
    pub fn mutes(&self, tier: &str, category: &str) -> bool {
        tier == MUTABLE_TIER && self.muted_categories.contains(category)
    }
}

pub fn derive(verdicts: &[VerdictRecord], cfg: &LearnPolicy) -> LearnedPolicy {
    let mut out = LearnedPolicy::default();
    if !cfg.enabled {
        return out;
    }
    let mut by_category: BTreeMap<&str, Vec<&VerdictRecord>> = BTreeMap::new();
    for v in verdicts.iter().filter(|v| v.posted.tier == MUTABLE_TIER) {
        by_category
            .entry(v.posted.category.as_str())
            .or_default()
            .push(v);
    }
    for (category, vs) in by_category {
        let c = cell(
            CellKey {
                category: category.into(),
                tier: MUTABLE_TIER.into(),
                model: "*".into(),
            },
            &vs,
            cfg.min_verdicts,
        );
        if !c.insufficient && c.high < cfg.mute_upper_bound {
            out.reasons.push(format!(
                "muted unproven {category} findings: {} of {} accepted, precision at most {:.2}",
                c.accepted,
                c.decided(),
                c.high
            ));
            out.muted_categories.insert(category.to_owned());
        }
    }
    if cfg.prefer_precise_reviewer {
        let mut by_role: BTreeMap<&str, Vec<&VerdictRecord>> = BTreeMap::new();
        for v in verdicts {
            by_role
                .entry(v.posted.reviewer.as_str())
                .or_default()
                .push(v);
        }
        let cells: Vec<_> = by_role
            .into_iter()
            .map(|(role, vs)| {
                (
                    role,
                    cell(
                        CellKey {
                            category: "*".into(),
                            tier: "*".into(),
                            model: role.into(),
                        },
                        &vs,
                        cfg.min_verdicts,
                    ),
                )
            })
            .filter(|(_, c)| !c.insufficient)
            .collect();
        // Prefer a reviewer only when both are measured and the intervals do not overlap.
        if let [(ra, a), (rb, b)] = cells.as_slice() {
            let pick = if a.low > b.high {
                Some((ra, a, b))
            } else if b.low > a.high {
                Some((rb, b, a))
            } else {
                None
            };
            if let Some((role, best, other)) = pick {
                out.reasons.push(format!(
                    "prefer {role} for single-reviewer medium-risk changes: precision {:.2} vs {:.2}",
                    best.precision.unwrap_or(0.0),
                    other.precision.unwrap_or(0.0)
                ));
                out.preferred_reviewer = Some((*role).to_owned());
            }
        }
    }
    out
}
