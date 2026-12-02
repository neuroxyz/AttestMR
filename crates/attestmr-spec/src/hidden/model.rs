use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TestLanguage {
    Python,
    TypeScript,
    /// The project's own language and test framework (JUnit, `go test`,
    /// xUnit, ...): each test is a file at its own path in the repository.
    Native,
}

impl TestLanguage {
    pub fn framework(self) -> &'static str {
        match self {
            TestLanguage::Python => "pytest",
            TestLanguage::TypeScript => "vitest",
            TestLanguage::Native => "the project's test framework",
        }
    }

    /// Hidden test file name for a test key.
    pub fn file_name(self, key: &str) -> String {
        match self {
            TestLanguage::Python => format!("{key}.py"),
            TestLanguage::TypeScript => format!("{key}.test.ts"),
            TestLanguage::Native => key.to_owned(),
        }
    }
}

/// One hidden acceptance test, tagged with the requirement and criterion it checks.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HiddenTest {
    /// File stem and, for Python, the test function name: `test_req001_c2_rejects_overlap`.
    pub key: String,
    pub requirement: String,
    /// 1-based index into the requirement's acceptance criteria.
    pub criterion: usize,
    pub code: String,
    /// Where a native test file goes, relative to the repository root.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CriterionRef {
    pub requirement: String,
    pub criterion: usize,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DroppedTest {
    pub key: String,
    pub requirement: String,
    pub criterion: usize,
    pub reason: String,
}

/// Everything sealed for one run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HiddenSuite {
    pub run_id: String,
    pub spec_hash: String,
    pub language: TestLanguage,
    /// The project language of a `Native` suite.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub native_language: Option<attestmr_core::config::Language>,
    pub author_model: String,
    pub tests: Vec<HiddenTest>,
    /// Criteria with no surviving test.
    pub unverified: Vec<CriterionRef>,
    pub dropped: Vec<DroppedTest>,
}

impl HiddenSuite {
    /// Surviving tests per criterion, in spec order.
    pub fn coverage(&self, spec: &crate::Spec) -> Vec<(CriterionRef, usize)> {
        let mut out = Vec::new();
        for r in &spec.requirements {
            for (i, c) in r.acceptance_criteria.iter().enumerate() {
                let n = self
                    .tests
                    .iter()
                    .filter(|t| t.requirement == r.id && t.criterion == i + 1)
                    .count();
                out.push((
                    CriterionRef {
                        requirement: r.id.clone(),
                        criterion: i + 1,
                        text: criterion_text(c),
                    },
                    n,
                ));
            }
        }
        out
    }
}

pub fn criterion_text(c: &crate::Criterion) -> String {
    format!("Given {}, when {}, then {}", c.given, c.when, c.then)
}

/// `REQ-001` → `req001`, for test keys.
pub fn req_slug(requirement: &str) -> String {
    requirement.to_ascii_lowercase().replace('-', "")
}
