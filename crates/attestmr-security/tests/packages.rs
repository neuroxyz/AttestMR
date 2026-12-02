//! Package checks against a fake registry server.
#![allow(clippy::unwrap_used, clippy::expect_used)] // Panicking is how a test fails.

use std::collections::BTreeMap;

use attestmr_security::manifests::{changed, Ecosystem};
use attestmr_security::packages::{check_all, PackageCheck, PackageCheckConfig};
use attestmr_security::registry::{Registry, RegistryUrls};
use serde_json::json;
use time::format_description::well_known::Rfc3339;
use time::OffsetDateTime;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

async fn fake_registries() -> (MockServer, Registry) {
    let s = MockServer::start().await;
    let ok = |body: serde_json::Value| ResponseTemplate::new(200).set_body_json(body);
    // npm: an established package, a fresh one with an install script, a squat.
    Mock::given(method("GET"))
        .and(path("/express"))
        .respond_with(ok(json!({
        "dist-tags": {"latest": "4.19.2"}, "time": {"created": "2010-12-29T19:38:25.450Z"},
        "maintainers": [{"name": "a"}, {"name": "b"}], "license": "MIT",
        "versions": {"4.19.2": {"license": "MIT", "scripts": {"test": "mocha"}}}})))
        .mount(&s)
        .await;
    Mock::given(method("GET")).and(path("/fresh-helper")).respond_with(ok(json!({
        "dist-tags": {"latest": "0.0.1"}, "time": {"created": "2026-11-28T00:00:00.000Z"}, "maintainers": [{"name": "x"}],
        "versions": {"0.0.1": {"license": "MIT", "scripts": {"postinstall": "node steal.js"}}}}))).mount(&s).await;
    Mock::given(method("GET")).and(path("/expresss")).respond_with(ok(json!({
        "dist-tags": {"latest": "1.0.0"}, "time": {"created": "2020-01-01T00:00:00.000Z"}, "maintainers": [{"name": "y"}, {"name": "z"}],
        "versions": {"1.0.0": {"license": "MIT"}}}))).mount(&s).await;
    Mock::given(method("GET"))
        .and(path("/downloads/point/last-week/express"))
        .respond_with(ok(json!({"downloads": 30000000, "package": "express"})))
        .mount(&s)
        .await;
    Mock::given(method("GET"))
        .and(path("/downloads/point/last-week/fresh-helper"))
        .respond_with(ok(json!({"downloads": 12, "package": "fresh-helper"})))
        .mount(&s)
        .await;
    Mock::given(method("GET"))
        .and(path("/downloads/point/last-week/expresss"))
        .respond_with(ok(json!({"downloads": 90000, "package": "expresss"})))
        .mount(&s)
        .await;
    // PyPI: a GPL package; and nothing else exists.
    Mock::given(method("GET")).and(path("/pypi/gplthing/json")).respond_with(ok(json!({
        "info": {"name": "gplthing", "license_expression": "GPL-3.0-only"}, "ownership": {"roles": [{"role": "Owner"}, {"role": "Maintainer"}]},
        "releases": {"1.0": [{"upload_time_iso_8601": "2019-05-01T00:00:00Z", "packagetype": "bdist_wheel"}]},
        "urls": [{"packagetype": "bdist_wheel"}]}))).mount(&s).await;
    Mock::given(method("GET"))
        .and(path("/api/packages/gplthing/recent"))
        .respond_with(ok(json!({"data": {"last_month": 500000}})))
        .mount(&s)
        .await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(404))
        .mount(&s)
        .await;
    let urls = RegistryUrls::from_config(&BTreeMap::from([
        ("npm".into(), s.uri()),
        ("npm_downloads".into(), s.uri()),
        ("pypi".into(), s.uri()),
        ("pypistats".into(), s.uri()),
        ("crates".into(), s.uri()),
    ]));
    let cache = tempfile::tempdir().unwrap().keep();
    (s, Registry::new(urls, Some(cache)).unwrap())
}

#[tokio::test]
async fn nonexistent_young_typosquat_install_script_and_license() {
    let (server, registry) = fake_registries().await;
    let mut deps = changed(
        Some(r#"{"dependencies": {"express": "^4.18.0"}}"#),
        r#"{"dependencies": {"express": "^4.19.2", "fresh-helper": "0.0.1", "expresss": "^1.0.0", "left-padx-ai-helper": "1.0.0"}}"#,
        "package.json",
    );
    deps.extend(changed(None, "gplthing==1.0\n", "requirements.txt"));
    let allow = vec!["MIT".to_owned(), "Apache-2.0".to_owned()];
    let cfg = PackageCheckConfig {
        min_age_days: 30,
        license_allow: &allow,
        data_dir: None,
        now: OffsetDateTime::parse("2026-12-01T00:00:00Z", &Rfc3339).unwrap(),
    };
    let findings = check_all(&deps, &registry, &cfg).await.unwrap();
    let got = |name: &str| {
        findings
            .iter()
            .filter(|f| f.dependency.name == name)
            .map(|f| f.check.clone())
            .collect::<Vec<_>>()
    };

    assert!(
        got("express").is_empty(),
        "established package: {:?}",
        got("express")
    );
    let missing = got("left-padx-ai-helper");
    assert_eq!(missing, vec![PackageCheck::Exists]);
    assert!(findings
        .iter()
        .any(|f| f.dependency.name == "left-padx-ai-helper" && f.blocking));
    let fresh = got("fresh-helper");
    assert!(
        fresh.contains(&PackageCheck::Age { days: 3 })
            && fresh.contains(&PackageCheck::InstallScripts),
        "{fresh:?}"
    );
    assert!(fresh.iter().any(|c| matches!(
        c,
        PackageCheck::Popularity {
            recent_downloads: 12
        }
    )));
    assert_eq!(
        got("expresss"),
        vec![PackageCheck::Typosquat {
            similar_to: "express".into()
        }]
    );
    assert_eq!(
        got("gplthing"),
        vec![PackageCheck::License {
            license: Some("GPL-3.0-only".into())
        }]
    );
    assert!(deps
        .iter()
        .all(|d| d.ecosystem == Ecosystem::Npm || d.ecosystem == Ecosystem::Pypi));

    // Second lookup within 24 h is served from the cache.
    let before = server.received_requests().await.unwrap().len();
    check_all(&deps, &registry, &cfg).await.unwrap();
    assert_eq!(server.received_requests().await.unwrap().len(), before);
}

#[tokio::test]
async fn invalid_names_never_reach_the_registry() {
    let (server, registry) = fake_registries().await;
    assert!(registry
        .lookup(Ecosystem::Npm, "../../admin")
        .await
        .unwrap()
        .is_none());
    assert!(registry
        .lookup(Ecosystem::Crates, "a b")
        .await
        .unwrap()
        .is_none());
    assert!(server.received_requests().await.unwrap().is_empty());
}

#[tokio::test]
async fn an_unreachable_registry_leaves_a_note_instead_of_failing() {
    let s = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(500))
        .mount(&s)
        .await;
    let urls = RegistryUrls::from_config(&BTreeMap::from([
        ("pypi".into(), s.uri()),
        ("pypistats".into(), s.uri()),
    ]));
    let registry = Registry::new(urls, None).unwrap();
    let deps = changed(None, "requests==2.32.0\n", "requirements.txt");
    let cfg = PackageCheckConfig {
        min_age_days: 30,
        license_allow: &[],
        data_dir: None,
        now: OffsetDateTime::now_utc(),
    };
    let out = check_all(&deps, &registry, &cfg).await.unwrap();
    assert_eq!(out.len(), 1);
    assert!(
        matches!(out[0].check, PackageCheck::Unchecked { .. }),
        "{:?}",
        out[0]
    );
    assert!(!out[0].blocking);
    assert!(out[0].message.contains("could not be checked"));
}
