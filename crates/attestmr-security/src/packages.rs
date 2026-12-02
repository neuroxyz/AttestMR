//! Checks on dependencies a change adds or alters.

use std::path::Path;

use serde::{Deserialize, Serialize};
use time::OffsetDateTime;

use crate::finding::Severity;
use crate::manifests::{Dependency, Ecosystem};
use crate::registry::{valid_name, PackageInfo, Registry};
use crate::typosquat::Popular;
use crate::SecurityError;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "check", rename_all = "SCREAMING_SNAKE_CASE")]
pub enum PackageCheck {
    /// The registry has no such package. Agents sometimes invent names that
    /// attackers later register, so this always blocks.
    Exists,
    Age {
        days: i64,
    },
    Popularity {
        recent_downloads: u64,
    },
    Maintainers {
        count: usize,
    },
    Typosquat {
        similar_to: String,
    },
    InstallScripts,
    SdistOnly,
    /// The registry could not be asked (outage, or air-gapped without a mirror).
    Unchecked {
        reason: String,
    },
    License {
        license: Option<String>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PackageFinding {
    pub dependency: Dependency,
    #[serde(flatten)]
    pub check: PackageCheck,
    pub severity: Severity,
    pub blocking: bool,
    pub message: String,
}

pub struct PackageCheckConfig<'a> {
    pub min_age_days: u32,
    pub license_allow: &'a [String],
    pub data_dir: Option<&'a Path>,
    pub now: OffsetDateTime,
}

/// Below these recent-download counts a package is flagged as little used.
fn low_downloads(eco: Ecosystem) -> u64 {
    match eco {
        Ecosystem::Pypi => 1_000,     // per month
        Ecosystem::Npm => 250,        // per week
        Ecosystem::Crates => 500,     // per 90 days
        Ecosystem::Packagist => 500,  // per month
        Ecosystem::Pub => 500,        // per 30 days
        Ecosystem::Nuget => 5_000,    // in total
        Ecosystem::Rubygems => 5_000, // in total
        // The Go proxy and Maven Central publish no download counts.
        Ecosystem::Go | Ecosystem::Maven => 0,
    }
}

fn license_allowed(license: &str, allow: &[String]) -> bool {
    // SPDX expressions: every alternative of an OR needs only one allowed side;
    // AND needs all. Treat any allowed alternative as acceptable.
    let normalised = license.replace(['(', ')'], " ");
    normalised
        .split(" OR ")
        .chain(normalised.split('/'))
        .any(|alt| {
            alt.split(" AND ").all(|part| {
                let p = part.trim();
                allow.iter().any(|a| a.eq_ignore_ascii_case(p))
            })
        })
}

pub fn evaluate(
    dep: &Dependency,
    info: Option<&PackageInfo>,
    popular: &Popular,
    cfg: &PackageCheckConfig,
) -> Vec<PackageFinding> {
    let mut out = Vec::new();
    let mut push = |check: PackageCheck, severity: Severity, blocking: bool, message: String| {
        out.push(PackageFinding {
            dependency: dep.clone(),
            check,
            severity,
            blocking,
            message,
        });
    };
    if let Some(similar) = popular.imitated(&dep.name) {
        push(
            PackageCheck::Typosquat {
                similar_to: similar.clone(),
            },
            Severity::High,
            true,
            format!(
                "`{}` is one or two edits away from the popular package `{similar}`",
                dep.name
            ),
        );
    }
    let Some(info) = info else {
        let why = if valid_name(dep.ecosystem, &dep.name) {
            "does not exist in the registry"
        } else {
            "is not a valid package name"
        };
        push(
            PackageCheck::Exists,
            Severity::Critical,
            true,
            format!("`{}` {why}", dep.name),
        );
        return out;
    };
    if let Some(days) = info.age_days(cfg.now) {
        if days < i64::from(cfg.min_age_days) {
            push(
                PackageCheck::Age { days },
                Severity::Medium,
                false,
                format!("`{}` was first published {days} day(s) ago", dep.name),
            );
        }
    }
    if let Some(n) = info.recent_downloads {
        if n < low_downloads(dep.ecosystem) {
            push(
                PackageCheck::Popularity {
                    recent_downloads: n,
                },
                Severity::Medium,
                false,
                format!("`{}` has only {n} recent downloads", dep.name),
            );
        }
    }
    if info.maintainers == Some(1)
        && info
            .recent_downloads
            .is_some_and(|n| n < low_downloads(dep.ecosystem) * 10)
    {
        push(
            PackageCheck::Maintainers { count: 1 },
            Severity::Low,
            false,
            format!("`{}` has a single maintainer and little use", dep.name),
        );
    }
    if info.install_scripts {
        push(
            PackageCheck::InstallScripts,
            Severity::Medium,
            false,
            format!("`{}` runs install scripts when installed", dep.name),
        );
    }
    if info.sdist_only {
        push(
            PackageCheck::SdistOnly,
            Severity::Low,
            false,
            format!(
                "`{}` ships no wheel; installing it runs its build code",
                dep.name
            ),
        );
    }
    match &info.license {
        Some(l) if license_allowed(l, cfg.license_allow) => {}
        other => push(
            PackageCheck::License {
                license: other.clone(),
            },
            if other.is_some() {
                Severity::High
            } else {
                Severity::Medium
            },
            other.is_some(),
            format!(
                "`{}` license {} is not on the allow-list",
                dep.name,
                other.as_deref().unwrap_or("is unknown and")
            ),
        ),
    }
    out
}

pub async fn check_all(
    deps: &[Dependency],
    registry: &Registry,
    cfg: &PackageCheckConfig<'_>,
) -> Result<Vec<PackageFinding>, SecurityError> {
    let mut out = Vec::new();
    let mut lists: std::collections::BTreeMap<Ecosystem, Popular> =
        std::collections::BTreeMap::new();
    for dep in deps {
        let popular = lists
            .entry(dep.ecosystem)
            .or_insert_with(|| Popular::load(dep.ecosystem, cfg.data_dir));
        // One registry that cannot be reached must not stop the other checks.
        match registry.lookup(dep.ecosystem, &dep.name).await {
            Ok(info) => out.extend(evaluate(dep, info.as_ref(), popular, cfg)),
            Err(e) => {
                let reason: String = e.to_string().chars().take(200).collect();
                out.push(PackageFinding {
                    dependency: dep.clone(),
                    message: format!("`{}` could not be checked: {reason}", dep.name),
                    check: PackageCheck::Unchecked { reason },
                    severity: Severity::Low,
                    blocking: false,
                });
            }
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spdx_expressions() {
        let allow = vec!["MIT".to_owned(), "Apache-2.0".to_owned()];
        assert!(license_allowed("MIT OR Apache-2.0", &allow));
        assert!(license_allowed("(MIT OR GPL-3.0)", &allow));
        assert!(license_allowed("MIT/Apache-2.0", &allow));
        assert!(!license_allowed("GPL-3.0-only", &allow));
        assert!(!license_allowed("MIT AND GPL-3.0", &allow));
    }
}
