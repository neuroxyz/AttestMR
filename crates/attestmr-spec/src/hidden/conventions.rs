//! What the repository's own tests look like: framework and fixture names. The
//! test author gets only this and the public contract, never source code.

use std::path::Path;

use attestmr_core::config::Language;
use serde::{Deserialize, Serialize};

use super::model::TestLanguage;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TestConventions {
    pub language: TestLanguage,
    /// Framework the repository itself uses, if detected (hidden tests always use pytest or vitest).
    pub repo_framework: Option<String>,
    /// Names of shared pytest fixtures (conftest.py), so tests can follow the same style.
    pub fixture_names: Vec<String>,
}

pub fn detect(repo: &Path, languages: &[Language]) -> Option<TestConventions> {
    let has = |p: &str| repo.join(p).exists();
    let package_json = std::fs::read_to_string(repo.join("package.json")).unwrap_or_default();
    let configured = languages.iter().find_map(|l| match l {
        Language::Python => Some(TestLanguage::Python),
        Language::Typescript | Language::Javascript => Some(TestLanguage::TypeScript),
        // Function-level hidden tests exist for Python and TypeScript; other
        // languages get black-box tests against the HTTP and CLI contract.
        _ => None,
    });
    let language = configured.or_else(|| {
        if has("pyproject.toml") || has("setup.py") || has("requirements.txt") {
            Some(TestLanguage::Python)
        } else if !package_json.is_empty() {
            Some(TestLanguage::TypeScript)
        } else {
            None
        }
    })?;
    let repo_framework = match language {
        TestLanguage::Python => {
            let pyproject =
                std::fs::read_to_string(repo.join("pyproject.toml")).unwrap_or_default();
            (has("pytest.ini")
                || has("conftest.py")
                || has("tests/conftest.py")
                || pyproject.contains("[tool.pytest"))
            .then(|| "pytest".to_owned())
        }
        TestLanguage::TypeScript => ["vitest", "jest", "mocha"]
            .into_iter()
            .find(|f| package_json.contains(&format!("\"{f}\"")))
            .map(str::to_owned),
        TestLanguage::Native => None,
    };
    let mut fixture_names = Vec::new();
    if language == TestLanguage::Python {
        for conftest in ["conftest.py", "tests/conftest.py", "test/conftest.py"] {
            let text = std::fs::read_to_string(repo.join(conftest)).unwrap_or_default();
            let mut after_fixture = false;
            for line in text.lines() {
                let t = line.trim();
                if t.starts_with("@pytest.fixture") {
                    after_fixture = true;
                } else if after_fixture && t.starts_with("def ") {
                    if let Some(name) = t[4..].split('(').next() {
                        fixture_names.push(name.trim().to_owned());
                    }
                    after_fixture = false;
                }
            }
        }
    }
    Some(TestConventions {
        language,
        repo_framework,
        fixture_names,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_pytest_and_fixture_names() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("pyproject.toml"),
            "[tool.pytest.ini_options]\n",
        )
        .unwrap();
        std::fs::create_dir(dir.path().join("tests")).unwrap();
        std::fs::write(
            dir.path().join("tests/conftest.py"),
            "import pytest\n\n@pytest.fixture\ndef db_session():\n    yield 1\n",
        )
        .unwrap();
        let c = detect(dir.path(), &[]).unwrap();
        assert_eq!(c.language, TestLanguage::Python);
        assert_eq!(c.repo_framework.as_deref(), Some("pytest"));
        assert_eq!(c.fixture_names, vec!["db_session"]);
    }

    #[test]
    fn detects_typescript_framework_from_package_json() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("package.json"),
            r#"{"devDependencies": {"jest": "^29"}}"#,
        )
        .unwrap();
        let c = detect(dir.path(), &[]).unwrap();
        assert_eq!(c.language, TestLanguage::TypeScript);
        assert_eq!(c.repo_framework.as_deref(), Some("jest"));
    }
}
