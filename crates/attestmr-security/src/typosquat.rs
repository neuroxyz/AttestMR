//! Names one or two edits away from a popular package.

use std::collections::BTreeSet;
use std::path::Path;

use crate::manifests::Ecosystem;

const BUNDLED_NPM: &str = include_str!("../data/npm.txt");
const BUNDLED_CRATES: &str = include_str!("../data/crates.txt");
const BUNDLED_PYPI: &str = include_str!("../data/pypi.txt");

/// PEP 503 normalisation for PyPI; crates treat `-` and `_` alike.
pub fn normalise(eco: Ecosystem, name: &str) -> String {
    let lower = name.to_ascii_lowercase();
    match eco {
        Ecosystem::Pypi => {
            let mut out = String::new();
            for c in lower.chars() {
                if matches!(c, '-' | '_' | '.') {
                    if !out.ends_with('-') {
                        out.push('-');
                    }
                } else {
                    out.push(c);
                }
            }
            out
        }
        Ecosystem::Crates => lower.replace('_', "-"),
        _ => lower,
    }
}

/// Optimal string alignment distance (Damerau–Levenshtein with adjacent transpositions).
pub fn distance(a: &str, b: &str) -> usize {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    let mut d = vec![vec![0usize; b.len() + 1]; a.len() + 1];
    for (i, row) in d.iter_mut().enumerate() {
        row[0] = i;
    }
    for (j, cell) in d[0].iter_mut().enumerate() {
        *cell = j;
    }
    for i in 1..=a.len() {
        for j in 1..=b.len() {
            let cost = usize::from(a[i - 1] != b[j - 1]);
            d[i][j] = (d[i - 1][j] + 1)
                .min(d[i][j - 1] + 1)
                .min(d[i - 1][j - 1] + cost);
            if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                d[i][j] = d[i][j].min(d[i - 2][j - 2] + 1);
            }
        }
    }
    d[a.len()][b.len()]
}

pub struct Popular {
    names: BTreeSet<String>,
    /// Most popular first, to break ties between equally close names.
    ranked: Vec<String>,
    eco: Ecosystem,
}

impl Popular {
    /// The refreshed list in the data directory if present, else the bundled one.
    pub fn load(eco: Ecosystem, data_dir: Option<&Path>) -> Self {
        let file = match eco {
            Ecosystem::Pypi => "pypi.txt",
            Ecosystem::Npm => "npm.txt",
            Ecosystem::Crates => "crates.txt",
            Ecosystem::Go => "go.txt",
            Ecosystem::Maven => "maven.txt",
            Ecosystem::Packagist => "packagist.txt",
            Ecosystem::Nuget => "nuget.txt",
            Ecosystem::Pub => "pub.txt",
            Ecosystem::Rubygems => "rubygems.txt",
        };
        let refreshed =
            data_dir.and_then(|d| std::fs::read_to_string(d.join("popular").join(file)).ok());
        let text = refreshed.unwrap_or_else(|| {
            // No bundled popularity list for the other ecosystems yet; typo
            // checks for them use a refreshed list when one is present.
            match eco {
                Ecosystem::Pypi => BUNDLED_PYPI,
                Ecosystem::Npm => BUNDLED_NPM,
                Ecosystem::Crates => BUNDLED_CRATES,
                _ => "",
            }
            .to_owned()
        });
        Self::from_text(eco, &text)
    }

    pub fn from_text(eco: Ecosystem, text: &str) -> Self {
        let ranked: Vec<String> = text
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty() && !l.starts_with('#'))
            .map(|n| normalise(eco, n))
            .collect();
        Self {
            names: ranked.iter().cloned().collect(),
            ranked,
            eco,
        }
    }

    pub fn len(&self) -> usize {
        self.names.len()
    }

    pub fn is_empty(&self) -> bool {
        self.names.is_empty()
    }

    /// The popular package `name` imitates, if any.
    pub fn imitated(&self, name: &str) -> Option<String> {
        let n = normalise(self.eco, name);
        // Short names collide by chance; the package itself is not a squat.
        if n.chars().count() < 4 || self.names.contains(&n) {
            return None;
        }
        // npm scopes: compare the bare name too (@evil/lodahs vs lodash).
        let bare = n.rsplit('/').next().unwrap_or(&n).to_owned();
        // The closest popular name wins; among equally close ones, the more popular.
        self.ranked
            .iter()
            .enumerate()
            .filter(|(_, p)| p.chars().count() >= 4)
            .filter_map(|(rank, p)| {
                let d = distance(&n, p).min(if bare != n {
                    distance(&bare, p)
                } else {
                    usize::MAX
                });
                ((1..=2).contains(&d) || (bare != n && d == 0)).then_some((d, rank, p))
            })
            .min_by_key(|(d, rank, _)| (*d, *rank))
            .map(|(_, _, p)| p.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn distances() {
        assert_eq!(
            distance("requests", "reqeusts"),
            1,
            "transposition counts once"
        );
        assert_eq!(distance("lodash", "lodahs"), 1);
        assert_eq!(distance("serde", "serde_json"), 5);
    }

    #[test]
    fn bundled_lists_catch_squats() {
        let npm = Popular::load(Ecosystem::Npm, None);
        assert!(npm.len() >= 4000);
        assert_eq!(npm.imitated("expresss").as_deref(), Some("express"));
        assert_eq!(
            npm.imitated("@evil/lodash").as_deref(),
            Some("lodash"),
            "scoped copy of a popular name"
        );
        assert_eq!(npm.imitated("express"), None);
        let crates = Popular::load(Ecosystem::Crates, None);
        assert_eq!(crates.imitated("serde-jsno").as_deref(), Some("serde-json"));
        assert_eq!(
            crates.imitated("serde_json"),
            None,
            "underscore and dash are the same crate name"
        );
        let pypi = Popular::from_text(Ecosystem::Pypi, "requests\nnumpy\n");
        assert_eq!(pypi.imitated("reqeusts").as_deref(), Some("requests"));
        assert_eq!(pypi.imitated("Requests"), None);
    }
}
