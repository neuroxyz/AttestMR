//! Real lookups against the public registries: one well-known package and
//! one invented name per ecosystem. Network only with ATTESTMR_REGISTRY_LIVE=1.
#![allow(clippy::unwrap_used, clippy::expect_used)] // Panicking is how a test fails.

use std::collections::BTreeMap;

use attestmr_security::manifests::Ecosystem;
use attestmr_security::registry::{Registry, RegistryUrls};

#[tokio::test]
async fn known_packages_exist_and_invented_ones_do_not() {
    if std::env::var("ATTESTMR_REGISTRY_LIVE").as_deref() != Ok("1") {
        eprintln!("skipping: set ATTESTMR_REGISTRY_LIVE=1");
        return;
    }
    let reg = Registry::new(RegistryUrls::from_config(&BTreeMap::new()), None).unwrap();
    for (eco, real, fake) in [
        (
            Ecosystem::Go,
            "github.com/gin-gonic/gin",
            "github.com/acme-nonexistent-9137/totally-made-up",
        ),
        (
            Ecosystem::Maven,
            "org.springframework.boot:spring-boot-starter-web",
            "com.acme.nonexistent9137:made-up-starter",
        ),
        (
            Ecosystem::Packagist,
            "laravel/framework",
            "acme-nonexistent-9137/made-up",
        ),
        (Ecosystem::Nuget, "Serilog", "Acme.Nonexistent9137.MadeUp"),
        (Ecosystem::Pub, "http", "acme_nonexistent_9137_made_up"),
        (
            Ecosystem::Rubygems,
            "rails",
            "acme-nonexistent-9137-made-up",
        ),
    ] {
        let info = reg.lookup(eco, real).await.unwrap();
        let info = info.unwrap_or_else(|| panic!("{eco:?} {real} should exist"));
        eprintln!(
            "{eco:?} {real}: first {:?}, downloads {:?}, license {:?}",
            info.first_release, info.recent_downloads, info.license
        );
        assert!(
            reg.lookup(eco, fake).await.unwrap().is_none(),
            "{eco:?} {fake} should not exist"
        );
    }
}
