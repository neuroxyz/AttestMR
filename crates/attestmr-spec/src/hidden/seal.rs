//! Sealing: hidden tests are stored outside the repository, in the data
//! directory, encrypted with age. Only hashes go to the event log.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use age::secrecy::ExposeSecret;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::author::HiddenError;
use super::model::HiddenSuite;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ManifestEntry {
    pub key: String,
    pub requirement: String,
    pub criterion: usize,
    pub sha256: String,
}

/// Recorded in the event log; enough to audit the suite without revealing it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Manifest {
    pub run_id: String,
    pub spec_hash: String,
    pub author_model: String,
    pub bundle_sha256: String,
    pub tests: Vec<ManifestEntry>,
    pub unverified: usize,
    pub dropped: usize,
}

fn sha(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

/// `<data_dir>/hidden/<run-id>/`.
pub fn sealed_dir(data_dir: &Path, run_id: &str) -> PathBuf {
    data_dir.join("hidden").join(run_id)
}

/// A new key pair as `(secret identity, public recipient)`.
pub fn keygen() -> (String, String) {
    let identity = age::x25519::Identity::generate();
    let recipient = identity.to_public().to_string();
    (identity.to_string().expose_secret().to_owned(), recipient)
}

fn identity(secret: &str) -> Result<age::x25519::Identity, HiddenError> {
    secret.trim().parse::<age::x25519::Identity>().map_err(|_| {
        HiddenError::Seal("the sealing key is not an age identity (AGE-SECRET-KEY-1...)".into())
    })
}

/// Encrypts the suite to the key's recipient and writes it with its manifest.
pub fn seal(data_dir: &Path, suite: &HiddenSuite, secret: &str) -> Result<Manifest, HiddenError> {
    let id = identity(secret)?;
    let plain = serde_json::to_vec(suite).map_err(|e| HiddenError::Seal(e.to_string()))?;
    let recipient = id.to_public();
    let encryptor =
        age::Encryptor::with_recipients(std::iter::once(&recipient as &dyn age::Recipient))
            .map_err(|e| HiddenError::Seal(e.to_string()))?;
    let mut bundle = Vec::new();
    let mut writer = encryptor
        .wrap_output(&mut bundle)
        .map_err(|e| HiddenError::Seal(e.to_string()))?;
    writer.write_all(&plain)?;
    writer.finish()?;

    let manifest = Manifest {
        run_id: suite.run_id.clone(),
        spec_hash: suite.spec_hash.clone(),
        author_model: suite.author_model.clone(),
        bundle_sha256: sha(&bundle),
        tests: suite
            .tests
            .iter()
            .map(|t| ManifestEntry {
                key: t.key.clone(),
                requirement: t.requirement.clone(),
                criterion: t.criterion,
                sha256: sha(t.code.as_bytes()),
            })
            .collect(),
        unverified: suite.unverified.len(),
        dropped: suite.dropped.len(),
    };
    let dir = sealed_dir(data_dir, &suite.run_id);
    std::fs::create_dir_all(&dir)?;
    std::fs::write(dir.join("suite.age"), &bundle)?;
    std::fs::write(
        dir.join("manifest.json"),
        serde_json::to_vec_pretty(&manifest).unwrap_or_default(),
    )?;
    Ok(manifest)
}

pub fn read_manifest(data_dir: &Path, run_id: &str) -> Result<Option<Manifest>, HiddenError> {
    match std::fs::read(sealed_dir(data_dir, run_id).join("manifest.json")) {
        Ok(b) => serde_json::from_slice(&b)
            .map(Some)
            .map_err(|e| HiddenError::Seal(e.to_string())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}

/// Decrypts the suite, checking the bundle and every test against the manifest.
pub fn unseal(data_dir: &Path, run_id: &str, secret: &str) -> Result<HiddenSuite, HiddenError> {
    let dir = sealed_dir(data_dir, run_id);
    let manifest = read_manifest(data_dir, run_id)?
        .ok_or_else(|| HiddenError::Seal(format!("no sealed tests for run {run_id}")))?;
    let bundle = std::fs::read(dir.join("suite.age"))?;
    if sha(&bundle) != manifest.bundle_sha256 {
        return Err(HiddenError::Seal(
            "the sealed bundle does not match its manifest".into(),
        ));
    }
    let id = identity(secret)?;
    let decryptor =
        age::Decryptor::new(&bundle[..]).map_err(|e| HiddenError::Seal(e.to_string()))?;
    let mut reader = decryptor
        .decrypt(std::iter::once(&id as &dyn age::Identity))
        .map_err(|_| HiddenError::Seal("cannot decrypt the hidden tests with this key".into()))?;
    let mut plain = Vec::new();
    reader.read_to_end(&mut plain)?;
    let suite: HiddenSuite =
        serde_json::from_slice(&plain).map_err(|e| HiddenError::Seal(e.to_string()))?;
    let matches = suite.tests.len() == manifest.tests.len()
        && suite
            .tests
            .iter()
            .zip(&manifest.tests)
            .all(|(t, m)| t.key == m.key && sha(t.code.as_bytes()) == m.sha256);
    if !matches || suite.spec_hash != manifest.spec_hash {
        return Err(HiddenError::Seal(
            "the decrypted tests do not match the manifest".into(),
        ));
    }
    Ok(suite)
}

/// The run's sealed suite: `None` when none was sealed (no tests authored),
/// an error when one exists but the key is missing or wrong.
pub fn read_suite(
    data_dir: &Path,
    run_id: &str,
    secret: Option<&str>,
) -> Result<Option<HiddenSuite>, HiddenError> {
    if read_manifest(data_dir, run_id)?.is_none() {
        return Ok(None);
    }
    let secret = secret.filter(|k| !k.trim().is_empty()).ok_or_else(|| {
        HiddenError::Seal("hidden tests are sealed but the sealing key is not set".into())
    })?;
    unseal(data_dir, run_id, secret).map(Some)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hidden::model::{HiddenTest, TestLanguage};

    fn suite() -> HiddenSuite {
        HiddenSuite {
            run_id: "r1".into(),
            spec_hash: "abc".into(),
            language: TestLanguage::Python,
            author_model: "m".into(),
            tests: vec![HiddenTest {
                key: "test_req001_c1_x".into(),
                requirement: "REQ-001".into(),
                criterion: 1,
                code: "def test_req001_c1_x():\n    assert submit(1) == 'pending-4471'\n".into(),
                path: None,
            }],
            unverified: vec![],
            dropped: vec![],
            native_language: None,
        }
    }

    #[test]
    fn round_trip_and_unreadable_without_the_key() {
        let dir = tempfile::tempdir().unwrap();
        let (secret, _) = keygen();
        let manifest = seal(dir.path(), &suite(), &secret).unwrap();
        assert_eq!(manifest.tests[0].requirement, "REQ-001");
        assert_eq!(unseal(dir.path(), "r1", &secret).unwrap(), suite());

        // Neither the bundle nor the manifest contains the test code.
        let on_disk = std::fs::read(sealed_dir(dir.path(), "r1").join("suite.age")).unwrap();
        let manifest_text =
            std::fs::read_to_string(sealed_dir(dir.path(), "r1").join("manifest.json")).unwrap();
        for needle in ["pending-4471", "assert submit"] {
            assert!(!String::from_utf8_lossy(&on_disk).contains(needle));
            assert!(!manifest_text.contains(needle));
        }

        let (other, _) = keygen();
        assert!(unseal(dir.path(), "r1", &other).is_err());
        assert!(unseal(dir.path(), "r1", "not a key").is_err());
    }

    #[test]
    fn tampered_bundle_is_rejected() {
        let dir = tempfile::tempdir().unwrap();
        let (secret, _) = keygen();
        seal(dir.path(), &suite(), &secret).unwrap();
        let path = sealed_dir(dir.path(), "r1").join("suite.age");
        let mut bytes = std::fs::read(&path).unwrap();
        let last = bytes.len() - 1;
        bytes[last] ^= 1;
        std::fs::write(&path, bytes).unwrap();
        assert!(unseal(dir.path(), "r1", &secret).is_err());
    }
}
