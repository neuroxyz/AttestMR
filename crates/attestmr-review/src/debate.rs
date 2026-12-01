//! Two blind reviewers, proof verification, clustering and tiers.

use std::collections::BTreeMap;

use attestmr_core::Role;
use attestmr_llm::{
    complete_structured, untrusted_block, CompletionRequest, LlmProvider, DATA_POLICY,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::inputs::{render, ReviewInput};
use crate::model::{Category, Proof, ReviewFinding, ReviewOutput};
use crate::verify::{verify, ProofRunner, Verdict, VerifyContext};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum Tier {
    /// Verified proof: posted as blocking with the proof attached.
    Proven,
    /// Both reviewers raised it without proof: posted as a non-blocking question.
    Agreed,
    /// One raised it and the other argued against: listed for the human.
    Disputed,
    /// One raised it without proof: not posted; kept for the precision study.
    SoloUnproven,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Member {
    pub reviewer: String,
    pub finding: ReviewFinding,
    pub verdict: Verdict,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TieredFinding {
    pub id: String,
    pub tier: Tier,
    pub category: Category,
    pub members: Vec<Member>,
    /// The verified proof, for PROVEN findings.
    pub proof: Option<Proof>,
    pub regression: bool,
    /// The other reviewer's argument, for DISPUTED findings.
    pub dispute: Option<String>,
    pub blocking: bool,
}

pub struct Reviewers<'a> {
    pub a: &'a dyn LlmProvider,
    pub b: Option<&'a dyn LlmProvider>,
    /// Judges proofs; defaults to the other reviewer when unset.
    pub judge: Option<&'a dyn LlmProvider>,
}

async fn review(
    provider: &dyn LlmProvider,
    role: Role,
    input: &ReviewInput,
    prefix: &str,
) -> Result<Vec<ReviewFinding>, attestmr_llm::LlmError> {
    let (system, user) = render(input);
    let out = complete_structured::<ReviewOutput>(
        provider,
        CompletionRequest::new(role).system(system).user(user),
    )
    .await?
    .value;
    Ok(out
        .findings
        .into_iter()
        .enumerate()
        .map(|(i, mut f)| {
            f.id = format!("{prefix}{}", i + 1);
            f
        })
        .collect())
}

fn overlaps(a: &ReviewFinding, b: &ReviewFinding) -> bool {
    a.category == b.category
        && a.location.file == b.location.file
        && a.location.start_line <= b.location.end_line + 3
        && b.location.start_line <= a.location.end_line + 3
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
struct SameDefect {
    /// Pairs of finding ids (one from each list) that describe the same defect.
    pairs: Vec<(String, String)>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
enum Position {
    Agree,
    Disagree,
    Unsure,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
struct Opinion {
    position: Position,
    argument: String,
}

/// Groups findings: location/category overlap first, then a dedupe pass that
/// may merge A/B findings describing the same defect elsewhere.
async fn cluster(members: Vec<Member>, dedupe: Option<&dyn LlmProvider>) -> Vec<Vec<Member>> {
    let mut groups: Vec<Vec<Member>> = Vec::new();
    for m in members {
        match groups
            .iter_mut()
            .find(|g| g.iter().any(|x| overlaps(&x.finding, &m.finding)))
        {
            Some(g) => g.push(m),
            None => groups.push(vec![m]),
        }
    }
    let Some(llm) = dedupe else { return groups };
    let solo_a: Vec<&ReviewFinding> = groups
        .iter()
        .filter(|g| g.len() == 1 && g[0].reviewer == "A")
        .map(|g| &g[0].finding)
        .collect();
    let solo_b: Vec<&ReviewFinding> = groups
        .iter()
        .filter(|g| g.len() == 1 && g[0].reviewer == "B")
        .map(|g| &g[0].finding)
        .collect();
    if solo_a.is_empty() || solo_b.is_empty() {
        return groups;
    }
    let req = CompletionRequest::new(Role::Judge)
        .system(format!("You match code-review findings from two reviewers that describe the same underlying defect.\n\n{DATA_POLICY}"))
        .user(format!(
            "List A:\n{}\n\nList B:\n{}\n\nReturn the pairs (A id, B id) that are the same defect.",
            untrusted_block("reviewer A findings", &serde_json::to_string_pretty(&solo_a).unwrap_or_default()),
            untrusted_block("reviewer B findings", &serde_json::to_string_pretty(&solo_b).unwrap_or_default())
        ));
    let Ok(same) = complete_structured::<SameDefect>(llm, req).await else {
        return groups;
    };
    for (a, b) in same.value.pairs {
        let ia = groups
            .iter()
            .position(|g| g.len() == 1 && g[0].finding.id == a && g[0].reviewer == "A");
        let ib = groups
            .iter()
            .position(|g| g.len() == 1 && g[0].finding.id == b && g[0].reviewer == "B");
        if let (Some(ia), Some(ib)) = (ia, ib) {
            let moved = groups[ib].remove(0);
            groups[ia].push(moved);
        }
    }
    groups.retain(|g| !g.is_empty());
    groups
}

async fn ask_other(
    other: &dyn LlmProvider,
    role: Role,
    input: &ReviewInput,
    finding: &ReviewFinding,
) -> Option<Opinion> {
    let (system, user) = render(input);
    let req = CompletionRequest::new(role).system(system).user(format!(
        "{user}\n\nAnother reviewer raised this finding without a verified proof. Do you agree it is a real problem? \
         Answer agree, disagree or unsure, with your argument.\n{}",
        untrusted_block("other reviewer's finding", &serde_json::to_string_pretty(finding).unwrap_or_default())
    ));
    complete_structured::<Opinion>(other, req)
        .await
        .ok()
        .map(|o| o.value)
}

/// Runs both reviewers, verifies every proof and assigns tiers.
pub async fn debate(
    input: &ReviewInput,
    reviewers: &Reviewers<'_>,
    runner: &dyn ProofRunner,
    runs: u32,
) -> Result<Vec<TieredFinding>, attestmr_llm::LlmError> {
    let (a, b) = tokio::join!(review(reviewers.a, Role::ReviewerA, input, "A"), async {
        match reviewers.b {
            Some(b) => review(b, Role::ReviewerB, input, "B").await.map(Some),
            None => Ok(None),
        }
    });
    let (a, b) = (a?, b?.unwrap_or_default());

    let mut members = Vec::new();
    for (name, findings) in [("A", a), ("B", b)] {
        let (author, author_role, other) = if name == "A" {
            (reviewers.a, Role::ReviewerA, reviewers.b)
        } else {
            (
                reviewers.b.unwrap_or(reviewers.a),
                Role::ReviewerB,
                Some(reviewers.a),
            )
        };
        for f in findings {
            let ctx = VerifyContext {
                runner,
                judge: reviewers.judge.or(other),
                author: Some(author),
                author_role,
                spec: &input.spec,
                runs,
            };
            let (verdict, proof) = verify(&f, &ctx).await;
            members.push(Member {
                reviewer: name.to_owned(),
                finding: ReviewFinding { proof, ..f },
                verdict,
            });
        }
    }

    let groups = cluster(members, reviewers.judge.or(reviewers.b)).await;
    let mut out = Vec::new();
    for (i, group) in groups.into_iter().enumerate() {
        let lead = group[0].finding.clone();
        let proven = group
            .iter()
            .find(|m| matches!(m.verdict, Verdict::Verified { .. }));
        let both =
            group.iter().any(|m| m.reviewer == "A") && group.iter().any(|m| m.reviewer == "B");
        let (tier, dispute) = if proven.is_some() {
            (Tier::Proven, None)
        } else if both {
            (Tier::Agreed, None)
        } else {
            let (other, role) = if group[0].reviewer == "A" {
                (reviewers.b, Role::ReviewerB)
            } else {
                (Some(reviewers.a), Role::ReviewerA)
            };
            match match other {
                Some(o) => ask_other(o, role, input, &lead).await,
                None => None,
            } {
                Some(Opinion {
                    position: Position::Agree,
                    ..
                }) => (Tier::Agreed, None),
                Some(Opinion {
                    position: Position::Disagree,
                    argument,
                }) => (Tier::Disputed, Some(argument)),
                _ => (Tier::SoloUnproven, None),
            }
        };
        let regression =
            proven.is_some_and(|m| matches!(m.verdict, Verdict::Verified { regression: true }));
        out.push(TieredFinding {
            id: format!("R{}", i + 1),
            tier,
            category: lead.category,
            proof: proven.map(|m| m.finding.proof.clone()),
            regression,
            dispute,
            blocking: tier == Tier::Proven && !lead.category.proof_optional(),
            members: group,
        });
    }
    out.sort_by_key(|t| t.tier);
    Ok(out)
}

/// Count of findings per tier, for reports.
pub fn tally(findings: &[TieredFinding]) -> BTreeMap<Tier, usize> {
    let mut m = BTreeMap::new();
    for f in findings {
        *m.entry(f.tier).or_default() += 1;
    }
    m
}
