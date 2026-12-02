//! Proof for other reviewers' comments: a claim from CodeRabbit, Copilot or
//! a person becomes a test that passes only if the claim is wrong, and the
//! test is run on the change. The comment is then labelled proven,
//! disproven or not provable, so a team keeps the review tool it pays for
//! and gets evidence for its comments.

use attestmr_core::Role;
use attestmr_llm::{
    complete_structured, untrusted_block, CompletionRequest, LlmProvider, DATA_POLICY,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::model::Proof;
use crate::verify::{ProofRunner, Revision, RunOutcome};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ClaimVerdict {
    /// The test fails on the change: the problem is real.
    Proven,
    /// The test passes on the change: the behaviour the claim doubts is fine.
    Disproven,
    /// No runnable test (not a testable claim, or the test did not run).
    NotProvable,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClaimResult {
    pub comment_id: u64,
    pub author: String,
    pub claim: String,
    pub verdict: ClaimVerdict,
    pub detail: String,
    /// The test, for anyone who wants to rerun it.
    pub proof: Option<Proof>,
    /// Also fails on the base: the problem was there before this change.
    pub pre_existing: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
struct ClaimProof {
    /// False when the comment makes no claim a test can check (style, praise, a question).
    testable: bool,
    /// A complete test file that PASSES if the code behaves correctly and
    /// FAILS if the reviewer's claim is right.
    test: Option<String>,
}

const SYSTEM: &str = "Another reviewer left a comment on a code change. Turn its claim into one executable test. \
The test must pass if the code behaves correctly and fail if the reviewer's claim about a defect is right. \
Use only the code shown; import the module under test the way the repository's tests do. \
If the comment is not a claim a test can check (style, naming, praise, a question), set testable to false.";

/// Proves or disproves one comment's claim against the change.
pub async fn prove_claim(
    model: &dyn LlmProvider,
    runner: &dyn ProofRunner,
    language: &str,
    diff: &str,
    comment_id: u64,
    author: &str,
    claim: &str,
) -> Result<ClaimResult, attestmr_llm::LlmError> {
    let request = CompletionRequest::new(Role::ReviewerA)
        .system(format!("{SYSTEM}\n\n{DATA_POLICY}"))
        .user(format!(
            "Test language: {language}\n\n{}\n\n{}",
            untrusted_block("diff", diff),
            untrusted_block("reviewer comment", claim)
        ));
    let answer = complete_structured::<ClaimProof>(model, request)
        .await?
        .value;
    let result = |verdict, detail: &str, proof: Option<Proof>, pre_existing| ClaimResult {
        comment_id,
        author: author.to_owned(),
        claim: claim.chars().take(500).collect(),
        verdict,
        detail: detail.to_owned(),
        proof,
        pre_existing,
    };
    let Some(code) = answer
        .test
        .filter(|t| answer.testable && !t.trim().is_empty())
    else {
        return Ok(result(
            ClaimVerdict::NotProvable,
            "not a claim a test can check",
            None,
            false,
        ));
    };
    let proof = Proof::FailingTest {
        language: language.to_owned(),
        code,
        path: None,
    };
    Ok(match runner.run(&proof, Revision::Head).await {
        RunOutcome::Reproduced => {
            let before = runner.run(&proof, Revision::Base).await == RunOutcome::Reproduced;
            result(
                ClaimVerdict::Proven,
                "the test fails on this change",
                Some(proof),
                before,
            )
        }
        RunOutcome::NotReproduced => result(
            ClaimVerdict::Disproven,
            "the test passes on this change",
            Some(proof),
            false,
        ),
        other => result(
            ClaimVerdict::NotProvable,
            &format!("the test did not run: {other:?}"),
            Some(proof),
            false,
        ),
    })
}

/// The summary comment posted back on the merge request.
pub fn summary(results: &[ClaimResult]) -> String {
    let count = |v: ClaimVerdict| results.iter().filter(|r| r.verdict == v).count();
    let mut md = format!(
        "**AttestMR checked {} comment(s) from other reviewers:** {} proven, {} disproven, {} not provable.\n\n",
        results.len(),
        count(ClaimVerdict::Proven),
        count(ClaimVerdict::Disproven),
        count(ClaimVerdict::NotProvable)
    );
    for r in results {
        let label = match r.verdict {
            ClaimVerdict::Proven if r.pre_existing => "proven (already on the base branch)",
            ClaimVerdict::Proven => "proven",
            ClaimVerdict::Disproven => "disproven",
            ClaimVerdict::NotProvable => "not provable",
        };
        let first: String = r
            .claim
            .lines()
            .next()
            .unwrap_or("")
            .chars()
            .take(120)
            .collect();
        md.push_str(&format!(
            "- {} on a comment by {}: \"{}\" ({})\n",
            label,
            r.author,
            first.replace('`', "'"),
            r.detail
        ));
    }
    md
}

#[cfg(test)]
mod tests {
    use super::*;
    use async_trait::async_trait;
    use attestmr_testkit::FakeLlm;

    /// Tests that contain "BUG" fail on the change; the rest pass.
    struct Runner;
    #[async_trait]
    impl ProofRunner for Runner {
        async fn run(&self, proof: &Proof, rev: Revision) -> RunOutcome {
            match (proof, rev) {
                (Proof::FailingTest { code, .. }, Revision::Head) if code.contains("BUG") => {
                    RunOutcome::Reproduced
                }
                _ => RunOutcome::NotReproduced,
            }
        }
    }

    #[tokio::test]
    async fn claims_are_proven_disproven_or_not_provable() {
        let llm = FakeLlm::new("m");
        llm.on_role(
            Role::ReviewerA,
            r#"{"testable": true, "test": "def test_x():\n    assert total([]) == 0  # BUG"}"#,
        );
        llm.on_role(
            Role::ReviewerA,
            r#"{"testable": true, "test": "def test_y():\n    assert total([1]) == 1"}"#,
        );
        llm.on_role(Role::ReviewerA, r#"{"testable": false, "test": null}"#);
        let diff = "+def total(xs): return sum(xs) + 1";
        let a = prove_claim(
            &llm,
            &Runner,
            "python",
            diff,
            1,
            "coderabbit",
            "total([]) returns 1",
        )
        .await
        .unwrap();
        let b = prove_claim(
            &llm,
            &Runner,
            "python",
            diff,
            2,
            "copilot",
            "total([1]) is wrong",
        )
        .await
        .unwrap();
        let c = prove_claim(&llm, &Runner, "python", diff, 3, "dana", "nit: rename xs")
            .await
            .unwrap();
        assert_eq!(
            (a.verdict.clone(), b.verdict.clone(), c.verdict.clone()),
            (
                ClaimVerdict::Proven,
                ClaimVerdict::Disproven,
                ClaimVerdict::NotProvable
            )
        );
        let md = summary(&[a, b, c]);
        assert!(
            md.contains(
                "3 comment(s) from other reviewers:** 1 proven, 1 disproven, 1 not provable"
            ),
            "{md}"
        );
        // The comment text reached the model only as untrusted data.
        assert!(llm.calls()[0].messages[0].content.contains("untrusted"));
    }
}
