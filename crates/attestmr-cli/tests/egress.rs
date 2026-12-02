//! Registry-only network access, end to end: a sandbox container reaches an
//! allow-listed registry through the egress proxy and nothing else.
//!
//! Needs a container runtime and internet access, so it only runs with
//! ATTESTMR_TEST_NETWORK=1. The proxy runs this crate's own binary inside
//! ubuntu:24.04, which must have a glibc compatible with the build host.
#![allow(clippy::unwrap_used, clippy::expect_used)] // Panicking is how a test fails.

use std::collections::BTreeMap;
use std::time::Duration;

use attestmr_core::config::ContainerRuntime;
use attestmr_sandbox::runtime::detect;
use attestmr_sandbox::{
    ContainerSandbox, Limits, Mount, Network, ProxySetup, Sandbox, SandboxSpec,
};

const CLIENT_IMAGE: &str = "curlimages/curl:8.11.1";
const PROXY_IMAGE: &str = "ubuntu:24.04";

#[tokio::test]
async fn only_allow_listed_registries_are_reachable() {
    if std::env::var("ATTESTMR_TEST_NETWORK").ok().as_deref() != Some("1") {
        eprintln!("skipping: set ATTESTMR_TEST_NETWORK=1 to run");
        return;
    }
    let rt = detect(ContainerRuntime::Auto).await.unwrap();
    for image in [CLIENT_IMAGE, PROXY_IMAGE] {
        let ok = std::process::Command::new(&rt.binary)
            .args(["pull", "-q", image])
            .status()
            .unwrap();
        assert!(ok.success(), "pull {image}");
    }
    let sandbox = ContainerSandbox::new(rt).with_proxy(ProxySetup {
        image: PROXY_IMAGE.into(),
        command: vec!["/usr/local/bin/attestmr".into(), "sandbox-proxy".into()],
        mounts: vec![Mount {
            host: env!("CARGO_BIN_EXE_attestmr").into(),
            container: "/usr/local/bin/attestmr".into(),
            read_only: true,
        }],
    });
    let dir = tempfile::tempdir().unwrap();
    let script = "\
        curl -sS -o /dev/null -w 'allowed=%{http_code}\\n' https://registry.npmjs.org/ ; \
        curl -sS -o /dev/null -w 'other=%{http_code}\\n' https://example.com/ 2>&1 | head -1 ; \
        curl -sS --noproxy '*' -m 5 -o /dev/null https://registry.npmjs.org/ 2>/dev/null && echo DIRECT_OK || echo DIRECT_BLOCKED";
    let spec = SandboxSpec {
        image: CLIENT_IMAGE.into(),
        command: vec!["sh".into(), "-c".into(), script.into()],
        workdir: dir.path().to_path_buf(),
        env: BTreeMap::new(),
        network: Network::Registries(vec!["registry.npmjs.org".into()]),
        limits: Limits {
            cpus: 1.0,
            memory_mb: 256,
            pids: 64,
            timeout: Duration::from_secs(60),
            tmpfs_mb: 16,
        },
        output_limit: 16 * 1024,
        mounts: Vec::new(),
        docker: None,
    };
    let out = sandbox.run(&spec).await.unwrap();
    assert!(out.stdout.contains("allowed=200"), "{out:?}");
    assert!(!out.stdout.contains("other=200"), "{out:?}");
    assert!(out.stdout.contains("DIRECT_BLOCKED"), "{out:?}");
}
