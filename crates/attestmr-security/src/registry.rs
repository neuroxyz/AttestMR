//! Package registry metadata: PyPI (+ pypistats), npm (+ downloads API),
//! crates.io, the Go module proxy, Maven Central, Packagist, NuGet, pub.dev
//! and RubyGems, cached on disk for 24 hours.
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
    "attestmr/",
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
    pub go: String,
    pub maven: String,
    pub packagist: String,
    pub packagist_stats: String,
    pub nuget: String,
    pub nuget_search: String,
    pub pub_dev: String,
    pub rubygems: String,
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
            go: get("go", "https://proxy.golang.org"),
            maven: get("maven", "https://repo1.maven.org/maven2"),
            packagist: get("packagist", "https://repo.packagist.org"),
            packagist_stats: get("packagist_stats", "https://packagist.org"),
            nuget: get("nuget", "https://api.nuget.org/v3-flatcontainer"),
            nuget_search: get("nuget_search", "https://azuresearch-usnc.nuget.org"),
            pub_dev: get("pub", "https://pub.dev"),
            rubygems: get("rubygems", "https://rubygems.org"),
        }
    }
}

static NAMES: LazyLock<Vec<(Ecosystem, Option<Regex>)>> = LazyLock::new(|| {
    [
        (Ecosystem::Pypi, r"^[A-Za-z0-9][A-Za-z0-9._-]{0,213}$"),
        (
            Ecosystem::Npm,
            r"^(@[a-z0-9][a-z0-9._~-]*/)?[a-z0-9._~-][a-z0-9._~-]{0,213}$",
        ),
        (Ecosystem::Crates, r"^[A-Za-z][A-Za-z0-9_-]{0,63}$"),
        // A host with a dot, then path elements; no `..`, no scheme.
        (
            Ecosystem::Go,
            r"^[A-Za-z0-9-]+(\.[A-Za-z0-9-]+)+(/[A-Za-z0-9._~-]+)*$",
        ),
        (
            Ecosystem::Maven,
            r"^[A-Za-z0-9_-]+(\.[A-Za-z0-9_-]+)*:[A-Za-z0-9._-]+$",
        ),
        (
            Ecosystem::Packagist,
            r"^[a-z0-9]([_.-]?[a-z0-9]+)*/[a-z0-9](([_.]|-{1,2})?[a-z0-9]+)*$",
        ),
        (Ecosystem::Nuget, r"^[A-Za-z0-9_][A-Za-z0-9_.-]{0,99}$"),
        (Ecosystem::Pub, r"^[a-z][a-z0-9_]{0,63}$"),
        (Ecosystem::Rubygems, r"^[A-Za-z0-9][A-Za-z0-9._-]{0,99}$"),
    ]
    .into_iter()
    .map(|(e, r)| (e, Regex::new(r).ok()))
    .collect()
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
        let client = attestmr_core::privacy::guard_client(reqwest::Client::builder())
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
            Ecosystem::Go => self.go(name).await?,
            Ecosystem::Maven => self.maven(name).await?,
            Ecosystem::Packagist => self.packagist(name).await?,
            Ecosystem::Nuget => self.nuget(name).await?,
            Ecosystem::Pub => self.pub_dev(name).await?,
            Ecosystem::Rubygems => self.rubygems(name).await?,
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
            // The Go proxy answers 410 Gone for modules it cannot find.
            404 | 410 => Ok(None),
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

    /// Answers without a body: whether the URL exists.
    async fn exists(&self, url: &str) -> Result<bool, SecurityError> {
        let resp = self.client.get(url).send().await.map_err(|e| {
            SecurityError::Config(format!("registry request failed: {}", e.without_url()))
        })?;
        match resp.status().as_u16() {
            404 | 410 => Ok(false),
            200 => Ok(true),
            s => Err(SecurityError::Config(format!("registry answered HTTP {s}"))),
        }
    }

    async fn go(&self, module: &str) -> Result<Option<PackageInfo>, SecurityError> {
        // The proxy's case encoding: an upper-case letter becomes `!` and its lower case.
        let escaped: String = module
            .chars()
            .flat_map(|c| {
                if c.is_ascii_uppercase() {
                    vec!['!', c.to_ascii_lowercase()]
                } else {
                    vec![c]
                }
            })
            .collect();
        let base = format!("{}/{escaped}/@v", self.urls.go);
        let resp = self
            .client
            .get(format!("{base}/list"))
            .send()
            .await
            .map_err(|e| {
                SecurityError::Config(format!("registry request failed: {}", e.without_url()))
            })?;
        match resp.status().as_u16() {
            404 | 410 => return Ok(None),
            200 => {}
            s => return Err(SecurityError::Config(format!("registry answered HTTP {s}"))),
        }
        let list = resp
            .text()
            .await
            .map_err(|e| SecurityError::Parse(e.to_string()))?;
        let mut versions: Vec<(Vec<u64>, String)> = list
            .lines()
            .filter(|v| !v.contains('-'))
            .map(|v| {
                let nums = v
                    .trim_start_matches('v')
                    .split('.')
                    .map(|p| p.parse().unwrap_or(0))
                    .collect();
                (nums, v.to_owned())
            })
            .collect();
        versions.sort();
        // A module with only pseudo-versions has no list; @latest still answers.
        let first = match versions.first() {
            Some((_, v)) => self.get(&format!("{base}/{v}.info")).await?,
            None => {
                self.get(&format!("{}/{escaped}/@latest", self.urls.go))
                    .await?
            }
        };
        let Some(first) = first else { return Ok(None) };
        Ok(Some(PackageInfo {
            name: module.to_owned(),
            first_release: first.get("Time").and_then(Value::as_str).map(String::from),
            recent_downloads: None,
            maintainers: None,
            license: None,
            install_scripts: false,
            sdist_only: false,
        }))
    }

    async fn maven(&self, coordinates: &str) -> Result<Option<PackageInfo>, SecurityError> {
        let Some((group, artifact)) = coordinates.split_once(':') else {
            return Ok(None);
        };
        let url = format!(
            "{}/{}/{artifact}/maven-metadata.xml",
            self.urls.maven,
            group.replace('.', "/")
        );
        if !self.exists(&url).await? {
            return Ok(None);
        }
        // Central publishes no download counts, and first-release dates need
        // a per-version request; existence is what catches invented artifacts.
        Ok(Some(PackageInfo {
            name: coordinates.to_owned(),
            first_release: None,
            recent_downloads: None,
            maintainers: None,
            license: None,
            install_scripts: false,
            sdist_only: false,
        }))
    }

    async fn packagist(&self, name: &str) -> Result<Option<PackageInfo>, SecurityError> {
        let Some(v) = self
            .get(&format!("{}/p2/{name}.json", self.urls.packagist))
            .await?
        else {
            return Ok(None);
        };
        let releases: Vec<&Value> = v
            .pointer(&format!(
                "/packages/{}",
                name.replace('~', "~0").replace('/', "~1")
            ))
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .collect();
        let first_release = releases
            .iter()
            .filter_map(|r| r.get("time").and_then(Value::as_str))
            .min()
            .map(String::from);
        let license = releases
            .first()
            .and_then(|r| r.get("license"))
            .and_then(Value::as_array)
            .map(|l| {
                l.iter()
                    .filter_map(Value::as_str)
                    .collect::<Vec<_>>()
                    .join(" OR ")
            })
            .filter(|l| !l.is_empty());
        let recent_downloads = self
            .get(&format!(
                "{}/packages/{name}/stats.json",
                self.urls.packagist_stats
            ))
            .await
            .ok()
            .flatten()
            .and_then(|d| d.pointer("/downloads/monthly").and_then(Value::as_u64));
        Ok(Some(PackageInfo {
            name: name.to_owned(),
            first_release,
            recent_downloads,
            maintainers: None,
            license,
            install_scripts: false,
            sdist_only: false,
        }))
    }

    async fn nuget(&self, id: &str) -> Result<Option<PackageInfo>, SecurityError> {
        let lower = id.to_ascii_lowercase();
        if self
            .get(&format!("{}/{lower}/index.json", self.urls.nuget))
            .await?
            .is_none()
        {
            return Ok(None);
        }
        let recent_downloads = self
            .get(&format!(
                "{}/query?q=packageid:{lower}&prerelease=true&semVerLevel=2.0.0",
                self.urls.nuget_search
            ))
            .await
            .ok()
            .flatten()
            .and_then(|d| d.pointer("/data/0/totalDownloads").and_then(Value::as_u64));
        Ok(Some(PackageInfo {
            name: id.to_owned(),
            first_release: None,
            recent_downloads,
            maintainers: None,
            license: None,
            install_scripts: false,
            sdist_only: false,
        }))
    }

    async fn pub_dev(&self, name: &str) -> Result<Option<PackageInfo>, SecurityError> {
        let Some(v) = self
            .get(&format!("{}/api/packages/{name}", self.urls.pub_dev))
            .await?
        else {
            return Ok(None);
        };
        let first_release = v
            .get("versions")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|x| x.get("published").and_then(Value::as_str))
            .min()
            .map(String::from);
        let recent_downloads = self
            .get(&format!("{}/api/packages/{name}/score", self.urls.pub_dev))
            .await
            .ok()
            .flatten()
            .and_then(|d| d.get("downloadCount30Days").and_then(Value::as_u64));
        Ok(Some(PackageInfo {
            name: name.to_owned(),
            first_release,
            recent_downloads,
            maintainers: None,
            license: None,
            install_scripts: false,
            sdist_only: false,
        }))
    }

    async fn rubygems(&self, name: &str) -> Result<Option<PackageInfo>, SecurityError> {
        let Some(v) = self
            .get(&format!("{}/api/v1/gems/{name}.json", self.urls.rubygems))
            .await?
        else {
            return Ok(None);
        };
        let first_release = self
            .get(&format!(
                "{}/api/v1/versions/{name}.json",
                self.urls.rubygems
            ))
            .await
            .ok()
            .flatten()
            .and_then(|vs| {
                vs.as_array()?
                    .iter()
                    .filter_map(|x| x.get("created_at").and_then(Value::as_str))
                    .min()
                    .map(String::from)
            });
        Ok(Some(PackageInfo {
            name: name.to_owned(),
            first_release,
            recent_downloads: v.get("downloads").and_then(Value::as_u64),
            maintainers: None,
            license: v
                .get("licenses")
                .and_then(Value::as_array)
                .map(|l| {
                    l.iter()
                        .filter_map(Value::as_str)
                        .collect::<Vec<_>>()
                        .join(" OR ")
                })
                .filter(|l| !l.is_empty()),
            install_scripts: false,
            sdist_only: false,
        }))
    }
}
