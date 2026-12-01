#![allow(clippy::unwrap_used, clippy::expect_used)] // Panicking is how a test fails.
use std::process::Command;

#[test]
fn version_flag_prints_package_version() {
    let out = Command::new(env!("CARGO_BIN_EXE_attestmr"))
        .arg("--version")
        .output()
        .expect("run attestmr binary");
    assert!(out.status.success());
    let stdout = String::from_utf8(out.stdout).expect("utf-8 output");
    assert_eq!(
        stdout.trim(),
        format!("attestmr {}", env!("CARGO_PKG_VERSION"))
    );
}
