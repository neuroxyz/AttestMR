//! Package registry metadata: PyPI (+ pypistats), npm (+ downloads API) and
//! crates.io, cached on disk for 24 hours.
//!
//! Requests go only to the configured registry hosts, names are validated
//! before they become part of a URL, and responses are parsed as data.

use std::path::{Path, PathBuf};
use std::sync::LazyLock;
use std::time::{Duration, SystemTime};

use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use time::format_description::well_known::Rfc3339;
use time::OffsetDateTime;
use tokio::sync::Mutex;

use crate::manifests::Ecosystem;
use crate::SecurityError;

const CACHE_TTL: Duration = Duration::from_secs(24 * 3600);
const USER_AGENT: &str = concat!(
    "proofgate/",
    env!("CARGO_PKG_VERSION"),
    " (dependency checks)"
);

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PackageInfo {
    pub name: String,
    pub first_release: Option<String>,
    /// Downloads in the registry's recent window (PyPI: last month, npm: last week, crates: 90 days).
    pub recent_downloads: Option<u64>,
    pub maintainers: Option<usize>,
    pub license: Option<String>,
    /// npm: the latest version declares preinstall/install/postinstall scripts.
    pub install_scripts: bool,
    /// PyPI: the latest release ships only a source distribution, which runs setup code on install.
    pub sdist_only: bool,
}

impl PackageInfo {
    pub fn age_days(&self, now: OffsetDateTime) -> Option<i64> {
        let created = OffsetDateTime::parse(self.first_release.as_deref()?, &Rfc3339).ok()?;
        Some((now - created).whole_days())
    }
}

#[derive(Debug, Clone)]
pub struct RegistryUrls {
    pub pypi: String,
    pub pypistats: String,
    pub npm: String,
    pub npm_downloads: String,
    pub crates: String,
}

impl RegistryUrls {
    pub fn from_config(map: &std::collections::BTreeMap<String, String>) -> Self {
        let get = |k: &str, d: &str| {
            map.get(k)
                .cloned()
                .unwrap_or_else(|| d.to_owned())
                .trim_end_matches('/')
                .to_owned()
        };
        Self {
            pypi: get("pypi", "https://pypi.org"),
            pypistats: get("pypistats", "https://pypistats.org"),
            npm: get("npm", "https://registry.npmjs.org"),
            npm_downloads: get("npm_downloads", "https://api.npmjs.org"),
            crates: get("crates", "https://crates.io"),
        }
    }
}

static NAMES: LazyLock<[(Ecosystem, Option<Regex>); 3]> = LazyLock::new(|| {
    [
        (
            Ecosystem::Pypi,
            Regex::new(r"^[A-Za-z0-9][A-Za-z0-9._-]{0,213}$").ok(),
        ),
        (
            Ecosystem::Npm,
            Regex::new(r"^(@[a-z0-9][a-z0-9._~-]*/)?[a-z0-9._~-][a-z0-9._~-]{0,213}$").ok(),
        ),
        (
            Ecosystem::Crates,
            Regex::new(r"^[A-Za-z][A-Za-z0-9_-]{0,63}$").ok(),
        ),
    ]
});

/// Whether `name` is a syntactically valid package name for the registry.
pub fn valid_name(eco: Ecosystem, name: &str) -> bool {
    NAMES
        .iter()
        .find(|(e, _)| *e == eco)
        .and_then(|(_, re)| re.as_ref())
        .is_some_and(|re| re.is_match(name))
}

pub struct Registry {
    client: reqwest::Client,
    urls: RegistryUrls,
    cache_dir: Option<PathBuf>,
    /// crates.io asks crawlers for at most one request per second.
    crates_gate: Mutex<Option<std::time::Instant>>,
}

#[derive(Serialize, Deserialize)]
struct Cached {
    fetched: u64,
    info: Option<PackageInfo>,
}

impl Registry {
    pub fn new(urls: RegistryUrls, cache_dir: Option<PathBuf>) -> Result<Self, SecurityError> {
        let client = reqwest::Client::builder()
            .user_agent(USER_AGENT)
            .timeout(Duration::from_secs(20))
            // Never follow a registry to another host.
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|e| SecurityError::Config(e.to_string()))?;
        Ok(Self {
            client,
            urls,
            cache_dir,
            crates_gate: Mutex::new(None),
        })
    }

    fn cache_path(&self, eco: Ecosystem, name: &str) -> Option<PathBuf> {
        let safe: String = name
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || "._-".contains(c) {
                    c
                } else {
                    '+'
                }
            })
            .collect();
        self.cache_dir.as_ref().map(|d| {
            d.join(format!("{eco:?}").to_lowercase())
                .join(format!("{safe}.json"))
        })
    }

    fn read_cache(path: &Path) -> Option<Option<PackageInfo>> {
        let c: Cached = serde_json::from_slice(&std::fs::read(path).ok()?).ok()?;
        let now = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .ok()?
            .as_secs();
        (now.saturating_sub(c.fetched) < CACHE_TTL.as_secs()).then_some(c.info)
    }

    /// Metadata for a package; `Ok(None)` when the registry has no such package.
    pub async fn lookup(
        &self,
        eco: Ecosystem,
        name: &str,
    ) -> Result<Option<PackageInfo>, SecurityError> {
        if !valid_name(eco, name) {
            return Ok(None);
        }
        let cache = self.cache_path(eco, name);
        if let Some(hit) = cache.as_deref().and_then(Self::read_cache) {
            return Ok(hit);
        }
        let info = match eco {
            Ecosystem::Pypi => self.pypi(name).await?,
            Ecosystem::Npm => self.npm(name).await?,
            Ecosystem::Crates => self.crates(name).await?,
        };
        if let Some(path) = cache {
            if let Some(dir) = path.parent() {
                let _ = std::fs::create_dir_all(dir);
            }
            let fetched = SystemTime::now()
                .duration_since(SystemTime::UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or(0);
            let _ = std::fs::write(
                path,
                serde_json::to_vec(&Cached {
                    fetched,
                    info: info.clone(),
                })
                .unwrap_or_default(),
            );
        }
        Ok(info)
    }

    async fn get(&self, url: &str) -> Result<Option<Value>, SecurityError> {
        let resp = self.client.get(url).send().await.map_err(|e| {
            SecurityError::Config(format!("registry request failed: {}", e.without_url()))
        })?;
        match resp.status().as_u16() {
            404 => Ok(None),
            200 => Ok(Some(
                resp.json()
                    .await
                    .map_err(|e| SecurityError::Parse(e.to_string()))?,
            )),
            s => Err(SecurityError::Config(format!("registry answered HTTP {s}"))),
        }
    }

    async fn pypi(&self, name: &str) -> Result<Option<PackageInfo>, SecurityError> {
        let Some(v) = self
            .get(&format!("{}/pypi/{name}/json", self.urls.pypi))
            .await?
        else {
            return Ok(None);
        };
        let first_release = v
            .get("releases")
            .and_then(Value::as_object)
            .into_iter()
            .flat_map(|r| r.values())
            .filter_map(Value::as_array)
            .flatten()
            .filter_map(|f| f.get("upload_time_iso_8601").and_then(Value::as_str))
            .min()
            .map(String::from);
        let latest: Vec<&Value> = v
            .get("urls")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .collect();
        let sdist_only = !latest.is_empty()
            && latest
                .iter()
                .all(|f| f.get("packagetype").and_then(Value::as_str) == Some("sdist"));
        let license = v
            .pointer("/info/license_expression")
            .and_then(Value::as_str)
            .or_else(|| v.pointer("/info/license").and_then(Value::as_str))
            .filter(|l| !l.is_empty() && l.len() < 100)
            .map(String::from);
        let maintainers = v
            .pointer("/ownership/roles")
            .and_then(Value::as_array)
            .map(Vec::len);
        // Download counts are a separate service; missing counts are not an error.
        let recent_downloads = self
            .get(&format!(
                "{}/api/packages/{}/recent",
                self.urls.pypistats,
                name.to_ascii_lowercase()
            ))
            .await
            .ok()
            .flatten()
            .and_then(|d| d.pointer("/data/last_month").and_then(Value::as_u64));
        Ok(Some(PackageInfo {
            name: name.to_owned(),
            first_release,
            recent_downloads,
            maintainers,
            license,
            install_scripts: false,
            sdist_only,
        }))
    }

    async fn npm(&self, name: &str) -> Result<Option<PackageInfo>, SecurityError> {
        let encoded = name.replace('/', "%2f");
        let Some(v) = self.get(&format!("{}/{encoded}", self.urls.npm)).await? else {
            return Ok(None);
        };
        let latest = v
            .pointer("/dist-tags/latest")
            .and_then(Value::as_str)
            .unwrap_or("");
        let version = v.get("versions").and_then(|vs| vs.get(latest));
        let install_scripts = version
            .and_then(|x| x.get("scripts"))
            .and_then(Value::as_object)
            .is_some_and(|s| {
                ["preinstall", "install", "postinstall"]
                    .iter()
                    .any(|k| s.contains_key(*k))
            });
        let license = version
            .and_then(|x| x.get("license"))
            .or_else(|| v.get("license"))
            .and_then(Value::as_str)
            .map(String::from);
        let recent_downloads = self
            .get(&format!(
                "{}/downloads/point/last-week/{name}",
                self.urls.npm_downloads
            ))
            .await
            .ok()
            .flatten()
            .and_then(|d| d.get("downloads").and_then(Value::as_u64));
        Ok(Some(PackageInfo {
            name: name.to_owned(),
            first_release: v
                .pointer("/time/created")
                .and_then(Value::as_str)
                .map(String::from),
            recent_downloads,
            maintainers: v.get("maintainers").and_then(Value::as_array).map(Vec::len),
            license,
            install_scripts,
            sdist_only: false,
        }))
    }

    async fn crates(&self, name: &str) -> Result<Option<PackageInfo>, SecurityError> {
        let mut gate = self.crates_gate.lock().await;
        if let Some(last) = *gate {
            let wait = Duration::from_secs(1).saturating_sub(last.elapsed());
            tokio::time::sleep(wait).await;
        }
        let v = self
            .get(&format!("{}/api/v1/crates/{name}", self.urls.crates))
            .await;
        let owners = self
            .get(&format!("{}/api/v1/crates/{name}/owners", self.urls.crates))
            .await
            .ok()
            .flatten();
        *gate = Some(std::time::Instant::now());
        drop(gate);
        let Some(v) = v? else { return Ok(None) };
        let max = v
            .pointer("/crate/max_version")
            .and_then(Value::as_str)
            .unwrap_or("");
        let license = v
            .get("versions")
            .and_then(Value::as_array)
            .and_then(|vs| {
                vs.iter()
                    .find(|x| x.get("num").and_then(Value::as_str) == Some(max))
            })
            .and_then(|x| x.get("license"))
            .and_then(Value::as_str)
            .map(String::from);
        Ok(Some(PackageInfo {
            name: name.to_owned(),
            first_release: v
                .pointer("/crate/created_at")
                .and_then(Value::as_str)
                .map(String::from),
            recent_downloads: v.pointer("/crate/recent_downloads").and_then(Value::as_u64),
            maintainers: owners
                .and_then(|o| o.get("users").and_then(Value::as_array).map(Vec::len)),
            license,
            install_scripts: false,
            sdist_only: false,
        }))
    }
}
