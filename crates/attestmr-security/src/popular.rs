//! Refreshing the popular-package lists used for typosquat checks.

use std::path::Path;

use serde_json::Value;

use crate::SecurityError;

const PYPI_TOP: &str = "https://hugovk.dev/top-pypi-packages/top-pypi-packages.min.json";
const NPM_HIGH_IMPACT: &str = "https://registry.npmjs.org/npm-high-impact/latest";

async fn json(client: &reqwest::Client, url: &str) -> Result<Value, SecurityError> {
    client
        .get(url)
        .send()
        .await
        .and_then(reqwest::Response::error_for_status)
        .map_err(|e| SecurityError::Config(format!("fetching {url}: {}", e.without_url())))?
        .json()
        .await
        .map_err(|e| SecurityError::Parse(e.to_string()))
}

/// Writes `<data_dir>/popular/{pypi,npm,crates}.txt` with up to `limit` names
/// each. Returns how many names each list got.
pub async fn refresh(
    data_dir: &Path,
    limit: usize,
) -> Result<Vec<(&'static str, usize)>, SecurityError> {
    // The lists come from public services; an air-gapped install keeps the bundled ones.
    if attestmr_core::privacy::air_gapped() {
        return Err(SecurityError::Config(
            "air-gapped mode: popular-package lists are fetched from public services; keep the bundled lists or copy refreshed ones into <data dir>/popular".into(),
        ));
    }
    let client = reqwest::Client::builder()
        .user_agent(concat!(
            "attestmr/",
            env!("CARGO_PKG_VERSION"),
            " (popular-package lists)"
        ))
        .build()
        .map_err(|e| SecurityError::Config(e.to_string()))?;
    let dir = data_dir.join("popular");
    std::fs::create_dir_all(&dir)?;
    let mut counts = Vec::new();

    let pypi = json(&client, PYPI_TOP).await?;
    let names: Vec<String> = pypi
        .get("rows")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|r| r.get("project").and_then(Value::as_str).map(String::from))
        .take(limit)
        .collect();
    std::fs::write(
        dir.join("pypi.txt"),
        format!("# Fetched from {PYPI_TOP}\n{}\n", names.join("\n")),
    )?;
    counts.push(("pypi", names.len()));

    // npm-high-impact (MIT) publishes its ranking as a JS module; unpkg serves
    // the published file as text, and the names are its quoted strings.
    let npm = json(&client, NPM_HIGH_IMPACT).await?;
    let version = npm
        .get("version")
        .and_then(Value::as_str)
        .unwrap_or("latest")
        .to_owned();
    let url = format!("https://unpkg.com/npm-high-impact@{version}/lib/top-download.js");
    let text = client
        .get(&url)
        .send()
        .await
        .and_then(reqwest::Response::error_for_status)
        .map_err(|e| SecurityError::Config(format!("fetching {url}: {}", e.without_url())))?
        .text()
        .await
        .map_err(|e| SecurityError::Parse(e.to_string()))?;
    let mut npm_names: Vec<String> = Vec::new();
    for line in text.lines() {
        let t = line.trim().trim_end_matches(',');
        if let Some(name) = t.strip_prefix('\'').and_then(|x| x.strip_suffix('\'')) {
            if !npm_names.iter().any(|n| n == name) {
                npm_names.push(name.to_owned());
            }
        }
    }
    npm_names.truncate(limit);
    std::fs::write(
        dir.join("npm.txt"),
        format!(
            "# From npm-high-impact {version} (MIT, by Titus Wormer)\n{}\n",
            npm_names.join("\n")
        ),
    )?;
    counts.push(("npm", npm_names.len()));

    let mut crates = Vec::new();
    let mut page = 1;
    while crates.len() < limit && page <= 100 {
        let v = json(
            &client,
            &format!("https://crates.io/api/v1/crates?sort=downloads&per_page=100&page={page}"),
        )
        .await?;
        let batch: Vec<String> = v
            .get("crates")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|c| c.get("name").and_then(Value::as_str).map(String::from))
            .collect();
        if batch.is_empty() {
            break;
        }
        crates.extend(batch);
        page += 1;
        // crates.io asks crawlers for one request per second.
        tokio::time::sleep(std::time::Duration::from_secs(1)).await;
    }
    crates.truncate(limit);
    std::fs::write(
        dir.join("crates.txt"),
        format!("# Fetched from the crates.io API\n{}\n", crates.join("\n")),
    )?;
    counts.push(("crates", crates.len()));
    Ok(counts)
}
