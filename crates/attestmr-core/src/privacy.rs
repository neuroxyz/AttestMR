//! Air-gapped mode: nothing leaves the organisation's network. Models run on
//! vLLM, Ollama or another self-hosted server, the forge is self-hosted, and
//! dependencies come from internal mirrors.
//!
//! Two layers enforce it. The configuration is refused when any host it
//! would contact is public ([`public_hosts`]). And every outbound client in
//! AttestMR asks [`check_url`] before connecting, so a host that reaches the
//! code some other way (a default URL, a redirect target, a new feature) is
//! refused at run time too.

use std::net::IpAddr;
use std::sync::OnceLock;

use crate::config::{Config, ForgeKind, ProviderKind};

/// Installed once per process, from the loaded configuration.
static GUARD: OnceLock<Guard> = OnceLock::new();

#[derive(Debug, Clone)]
struct Guard {
    allowed: Vec<String>,
}

/// Turns on the run-time check when the configuration is air-gapped.
/// Later calls are ignored; one process serves one configuration.
pub fn install(config: &Config) {
    if config.privacy.air_gapped {
        let _ = GUARD.set(Guard {
            allowed: config.privacy.allowed_hosts.clone(),
        });
    }
}

pub fn air_gapped() -> bool {
    GUARD.get().is_some()
}

/// A host on the organisation's own network: loopback, private and
/// link-local addresses, single-label names (container and service names
/// such as `ollama`), the private DNS suffixes, or one listed in
/// `privacy.allowed_hosts`.
pub fn is_private_host(host: &str, allowed: &[String]) -> bool {
    let h = host
        .trim_end_matches('.')
        .trim_start_matches('[')
        .trim_end_matches(']')
        .to_ascii_lowercase();
    if allowed.iter().any(|a| {
        let a = a.to_ascii_lowercase();
        h == a
            || a.strip_prefix("*.")
                .is_some_and(|suffix| h.ends_with(&format!(".{suffix}")))
    }) {
        return true;
    }
    if let Ok(ip) = h.parse::<IpAddr>() {
        return match ip {
            IpAddr::V4(v4) => v4.is_loopback() || v4.is_private() || v4.is_link_local(),
            IpAddr::V6(v6) => {
                v6.is_loopback()
                    // Unique local (fc00::/7) and link-local (fe80::/10).
                    || (v6.segments()[0] & 0xfe00) == 0xfc00
                    || (v6.segments()[0] & 0xffc0) == 0xfe80
            }
        };
    }
    h == "localhost"
        || !h.contains('.')
        || [
            ".localhost",
            ".local",
            ".internal",
            ".lan",
            ".home.arpa",
            ".corp",
            ".intranet",
            ".test",
        ]
        .iter()
        .any(|s| h.ends_with(s))
}

fn host_of(url: &str) -> Option<String> {
    let rest = url.split_once("://").map_or(url, |(_, r)| r);
    let authority = rest.split(['/', '?', '#']).next()?;
    let authority = authority.rsplit_once('@').map_or(authority, |(_, a)| a);
    let host = if authority.starts_with('[') {
        authority.split(']').next().map(|h| format!("{h}]"))?
    } else {
        authority.split(':').next()?.to_owned()
    };
    (!host.is_empty()).then_some(host)
}

/// Refuses a connection to a public host while air-gapped.
pub fn check_url(url: &str) -> Result<(), String> {
    let Some(guard) = GUARD.get() else {
        return Ok(());
    };
    let host = host_of(url)
        .ok_or_else(|| "air-gapped mode: cannot tell where this request goes".to_owned())?;
    check_host_with(&host, &guard.allowed)
}

pub fn check_host(host: &str) -> Result<(), String> {
    match GUARD.get() {
        Some(g) => check_host_with(host, &g.allowed),
        None => Ok(()),
    }
}

fn check_host_with(host: &str, allowed: &[String]) -> Result<(), String> {
    if is_private_host(host, allowed) {
        Ok(())
    } else {
        Err(format!(
            "air-gapped mode: refusing to contact {host}; it is not on the private network (add it to privacy.allowed_hosts if it is internal)"
        ))
    }
}

/// Every host the configuration would contact that is not private, with
/// what it is for. Empty means the configuration can run air-gapped.
pub fn public_hosts(config: &Config) -> Vec<(String, String)> {
    let allowed = &config.privacy.allowed_hosts;
    let mut out: Vec<(String, String)> = Vec::new();
    let mut check = |what: String, url_or_host: &str| {
        let host = host_of(url_or_host).unwrap_or_else(|| url_or_host.to_owned());
        if !is_private_host(&host, allowed) {
            out.push((what, host));
        }
    };
    for (name, p) in &config.providers {
        let url = match (p.kind, p.effective_base_url()) {
            (_, Some(u)) => u,
            (ProviderKind::Anthropic | ProviderKind::ClaudeCode, None) => {
                "https://api.anthropic.com".into()
            }
            (ProviderKind::OpenaiCompatible, None) => "https://api.openai.com/v1".into(),
        };
        check(format!("providers.{name}"), &url);
    }
    for (name, a) in &config.workers.agents {
        for e in &a.endpoints {
            check(format!("workers.agents.{name}.endpoints"), e);
        }
    }
    if let Some(f) = &config.forge {
        let url = f.base_url.clone().unwrap_or_else(|| match f.kind {
            ForgeKind::Github => "https://api.github.com".into(),
            ForgeKind::Gitlab => "https://gitlab.com".into(),
            ForgeKind::Bitbucket => "https://api.bitbucket.org".into(),
            ForgeKind::AzureDevops => "https://dev.azure.com".into(),
        });
        check("forge.base_url".into(), &url);
    }
    for h in &config.sandbox.registries {
        check("sandbox.registries".into(), h);
    }
    out
}

/// Resolves names for HTTP clients; while air-gapped it refuses public names,
/// and private-looking names that resolve to public addresses.
struct GuardResolver;

impl reqwest::dns::Resolve for GuardResolver {
    fn resolve(&self, name: reqwest::dns::Name) -> reqwest::dns::Resolving {
        let host = name.as_str().to_owned();
        Box::pin(async move {
            let boxed = |e: String| -> Box<dyn std::error::Error + Send + Sync> { e.into() };
            check_host(&host).map_err(boxed)?;
            let addrs: Vec<std::net::SocketAddr> =
                tokio::net::lookup_host((host.as_str(), 0)).await?.collect();
            let listed = GUARD
                .get()
                .is_some_and(|g| g.allowed.iter().any(|a| a.eq_ignore_ascii_case(&host)));
            if !listed {
                if let Some(public) = addrs
                    .iter()
                    .find(|a| !is_private_host(&a.ip().to_string(), &[]))
                {
                    return Err(boxed(format!(
                        "air-gapped mode: {host} resolves to the public address {}",
                        public.ip()
                    )));
                }
            }
            Ok(Box::new(addrs.into_iter()) as reqwest::dns::Addrs)
        })
    }
}

/// Applies the air-gap guard to an HTTP client: its name lookups and each
/// redirect go through [`check_host`]. A no-op unless air-gapped.
pub fn guard_client(builder: reqwest::ClientBuilder) -> reqwest::ClientBuilder {
    if !air_gapped() {
        return builder;
    }
    builder
        .dns_resolver(std::sync::Arc::new(GuardResolver))
        .redirect(reqwest::redirect::Policy::custom(|attempt| {
            if attempt.previous().len() >= 10 {
                return attempt.error("too many redirects");
            }
            match check_url(attempt.url().as_str()) {
                Ok(()) => attempt.follow(),
                Err(e) => attempt.error(e),
            }
        }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn private_and_public_hosts() {
        let allowed = vec!["llm.acme.com.bd".to_owned(), "*.mirror.acme.com".to_owned()];
        for h in [
            "localhost",
            "127.0.0.1",
            "10.2.3.4",
            "192.168.1.9",
            "172.20.0.5",
            "[::1]",
            "fd00::1",
            "ollama",
            "vllm.internal",
            "git.corp",
            "llm.acme.com.bd",
            "pypi.mirror.acme.com",
        ] {
            assert!(is_private_host(h, &allowed), "{h}");
        }
        for h in [
            "api.openai.com",
            "8.8.8.8",
            "github.com",
            "mirror.acme.com",
            "172.32.0.1",
            "pypi.org",
        ] {
            assert!(!is_private_host(h, &allowed), "{h}");
        }
    }

    #[test]
    fn hosts_from_urls() {
        assert_eq!(
            host_of("https://user:pw@git.corp:8443/api/v4").as_deref(),
            Some("git.corp")
        );
        assert_eq!(
            host_of("http://[fd00::1]:11434/v1").as_deref(),
            Some("[fd00::1]")
        );
        assert_eq!(host_of("pypi.org").as_deref(), Some("pypi.org"));
    }

    #[test]
    fn a_config_lists_what_would_leave_the_network() {
        let c = Config::from_toml(
            r#"
            [privacy]
            air_gapped = false
            [providers.local]
            kind = "openai_compatible"
            preset = "ollama"
            model = "qwen"
            roles = ["coder"]
            [providers.cloud]
            kind = "anthropic"
            model = "m"
            roles = ["reviewer_a"]
            [sandbox]
            registries = ["nexus.internal"]
            "#,
        )
        .unwrap();
        assert_eq!(
            public_hosts(&c),
            vec![("providers.cloud".to_owned(), "api.anthropic.com".to_owned())]
        );
        let err = Config::from_toml("[privacy]\nair_gapped = true\n")
            .unwrap_err()
            .to_string();
        assert!(
            err.contains(
                "sandbox.registries (pypi.org, files.pythonhosted.org, registry.npmjs.org and"
            ),
            "{err}"
        );
    }
}
