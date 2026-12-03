//! Package caches kept between runs, so a repository's second review does
//! not download every dependency again.
//!
//! Only install steps (the ones with registry access) take part. Before an
//! install, a saved cache for the same key is copied into the checkout's
//! `.pg-cache`; after a successful install with no saved cache yet, the
//! checkout's `.pg-cache` is saved under the key. The key covers the image,
//! the install command and every manifest, lock file and build script in
//! the checkout, so a change to any of them gets its own entry.
//!
//! Entries are written once and never updated, so a later run cannot change
//! what an earlier one saved. Code that runs during installation (a
//! `setup.py`, a build script) can still write into the entry its run
//! creates, which is why the cache is off unless the team turns it on.

use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

/// Files whose content decides what an install downloads or runs.
const MANIFESTS: &[&str] = &[
    "package.json",
    "package-lock.json",
    "npm-shrinkwrap.json",
    "yarn.lock",
    "pnpm-lock.yaml",
    "bun.lockb",
    ".npmrc",
    "requirements.txt",
    "requirements-dev.txt",
    "pyproject.toml",
    "setup.py",
    "setup.cfg",
    "uv.lock",
    "poetry.lock",
    "Pipfile",
    "Pipfile.lock",
    "pom.xml",
    "build.gradle",
    "build.gradle.kts",
    "settings.gradle",
    "settings.gradle.kts",
    "gradle.properties",
    "gradle.lockfile",
    "libs.versions.toml",
    "go.mod",
    "go.sum",
    "Cargo.toml",
    "Cargo.lock",
    "build.rs",
    "composer.json",
    "composer.lock",
    "Gemfile",
    "Gemfile.lock",
    "packages.lock.json",
    "Directory.Packages.props",
    "pubspec.yaml",
    "pubspec.lock",
    "Package.swift",
    "Package.resolved",
    "maven-wrapper.properties",
    "gradle-wrapper.properties",
];

/// Folders that hold installed or built output, not inputs.
const SKIP: &[&str] = &[
    "node_modules",
    "vendor",
    "target",
    "build",
    "dist",
    ".git",
    ".venv",
];

/// The cache key for an install run in `workdir`, or None when the checkout
/// has no manifest (nothing worth caching).
pub fn key(workdir: &Path, image: &str, command: &[String]) -> Option<String> {
    let mut found: Vec<(String, PathBuf)> = Vec::new();
    let walker = ignore::WalkBuilder::new(workdir)
        .hidden(false)
        .max_depth(Some(6))
        .filter_entry(|e| {
            let name = e.file_name().to_string_lossy();
            !(e.file_type().is_some_and(|t| t.is_dir())
                && (SKIP.contains(&name.as_ref()) || name.starts_with(".pg-")))
        })
        .build();
    for entry in walker.flatten() {
        let name = entry.file_name().to_string_lossy();
        if !MANIFESTS.contains(&name.as_ref()) && !name.ends_with(".csproj") {
            continue;
        }
        let rel = entry
            .path()
            .strip_prefix(workdir)
            .unwrap_or(entry.path())
            .to_string_lossy()
            .replace('\\', "/");
        found.push((rel, entry.path().to_path_buf()));
    }
    if found.is_empty() {
        return None;
    }
    found.sort();
    let mut h = Sha256::new();
    h.update(image.as_bytes());
    h.update([0]);
    for c in command {
        h.update(c.as_bytes());
        h.update([0]);
    }
    for (rel, path) in &found {
        h.update(rel.as_bytes());
        h.update([0]);
        h.update(std::fs::read(path).unwrap_or_default());
        h.update([0]);
    }
    Some(hex::encode(h.finalize()))
}

fn copy_tree(from: &Path, to: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(to)?;
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        let target = to.join(entry.file_name());
        let kind = entry.file_type()?;
        if kind.is_dir() {
            copy_tree(&entry.path(), &target)?;
        } else if kind.is_file() {
            std::fs::copy(entry.path(), &target)?;
        }
        // Links are left out: a link could point outside the cache.
    }
    Ok(())
}

/// Copies a saved cache into `workdir/.pg-cache` before an install.
/// Returns whether one was found.
pub fn restore(root: &Path, key: &str, workdir: &Path) -> bool {
    let entry = root.join(key);
    let target = workdir.join(".pg-cache");
    if !entry.is_dir() || target.exists() {
        return false;
    }
    match copy_tree(&entry, &target) {
        Ok(()) => true,
        Err(e) => {
            tracing::warn!(error = %e, "could not restore the dependency cache");
            let _ = std::fs::remove_dir_all(&target);
            false
        }
    }
}

/// Saves `workdir/.pg-cache` under `key` after a successful install, unless
/// an entry already exists: entries are never changed once written.
pub fn save(root: &Path, key: &str, workdir: &Path) {
    let source = workdir.join(".pg-cache");
    let entry = root.join(key);
    if !source.is_dir() || entry.exists() {
        return;
    }
    let partial = root.join(format!(".{key}.{}", uuid::Uuid::new_v4().simple()));
    let done = std::fs::create_dir_all(root)
        .and_then(|()| copy_tree(&source, &partial))
        .and_then(|()| std::fs::rename(&partial, &entry));
    if let Err(e) = done {
        let _ = std::fs::remove_dir_all(&partial);
        // Another run saving the same key at the same time is fine.
        if !entry.exists() {
            tracing::warn!(error = %e, "could not save the dependency cache");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_cache_is_saved_once_restored_for_the_same_inputs_and_keyed_by_them() {
        let root = tempfile::tempdir().unwrap();
        let first = tempfile::tempdir().unwrap();
        std::fs::write(first.path().join("requirements.txt"), "requests==2.32.3\n").unwrap();
        let cmd = vec!["pip install -r requirements.txt".to_owned()];
        let k = key(first.path(), "python:3.13", &cmd).unwrap();
        assert!(!restore(root.path(), &k, first.path()));
        std::fs::create_dir_all(first.path().join(".pg-cache/pip")).unwrap();
        std::fs::write(first.path().join(".pg-cache/pip/wheel"), "w1").unwrap();
        save(root.path(), &k, first.path());

        // The same inputs elsewhere get the saved cache.
        let second = tempfile::tempdir().unwrap();
        std::fs::write(second.path().join("requirements.txt"), "requests==2.32.3\n").unwrap();
        assert_eq!(
            key(second.path(), "python:3.13", &cmd).as_deref(),
            Some(k.as_str())
        );
        assert!(restore(root.path(), &k, second.path()));
        assert_eq!(
            std::fs::read_to_string(second.path().join(".pg-cache/pip/wheel")).unwrap(),
            "w1"
        );

        // A later run cannot change the saved entry.
        std::fs::write(second.path().join(".pg-cache/pip/wheel"), "tampered").unwrap();
        save(root.path(), &k, second.path());
        assert_eq!(
            std::fs::read_to_string(root.path().join(&k).join("pip/wheel")).unwrap(),
            "w1"
        );

        // Any change to a manifest, the image or the command is another key.
        std::fs::write(second.path().join("requirements.txt"), "requests==2.32.4\n").unwrap();
        assert_ne!(key(second.path(), "python:3.13", &cmd).unwrap(), k);
        assert_ne!(key(first.path(), "python:3.12", &cmd).unwrap(), k);
        assert!(key(tempfile::tempdir().unwrap().path(), "python:3.13", &cmd).is_none());
    }
}
