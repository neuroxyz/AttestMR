//! What reviewers return: findings that must carry executable proof.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum Category {
    Correctness,
    SpecMismatch,
    Security,
    Concurrency,
    DataLoss,
    Performance,
    ApiContract,
    Maintainability,
}

impl Category {
    /// Only these may come without proof, and then never block.
    pub fn proof_optional(self) -> bool {
        matches!(self, Category::Maintainability | Category::ApiContract)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Location {
    pub file: String,
    pub start_line: u32,
    pub end_line: u32,
}

/// What a repro script must show to count as a reproduction.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ExpectedSignal {
    /// Exit code the script must end with on the broken code.
    #[serde(default)]
    pub exit_code: Option<i32>,
    #[serde(default)]
    pub stdout_contains: Option<String>,
    #[serde(default)]
    pub stderr_contains: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ReproFile {
    pub path: String,
    pub content: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "type")]
pub enum Proof {
    /// A test that should pass if the code were correct. Outside Python and
    /// TypeScript, `path` says where the test file goes in the repository.
    FailingTest {
        language: String,
        code: String,
        #[serde(default)]
        path: Option<String>,
    },
    /// A script showing a crash, wrong output or exploit.
    ReproScript {
        command: String,
        files: Vec<ReproFile>,
        expected_signal: ExpectedSignal,
    },
    /// `function` called with `input` should return `expected`; turned into a unit test.
    Counterexample {
        function: String,
        input: serde_json::Value,
        expected: serde_json::Value,
        property: String,
    },
    /// Points at a security scanner finding, ideally with an exploit test.
    ScannerRef {
        finding_id: String,
        #[serde(default)]
        exploit_test: Option<String>,
    },
    /// Allowed only for maintainability and api_contract.
    None,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ReviewFinding {
    pub id: String,
    pub category: Category,
    #[serde(default)]
    pub requirement_ref: Option<String>,
    pub location: Location,
    /// One sentence.
    pub claim: String,
    /// What correct code would do, citing a requirement or a general correctness rule.
    pub expected_behaviour: String,
    pub proof: Proof,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ReviewOutput {
    pub findings: Vec<ReviewFinding>,
}
