//! Writing hidden tests with the "test_author" model, and validating them
//! against contract stubs before they are sealed.
//!
//! The author sees only the approved spec, the interface contract and the
//! repository's test conventions: never source code, never the coder's
//! prompts or output.

use std::sync::LazyLock;

use attestmr_core::config::SandboxConfig;
use attestmr_core::Role;
use attestmr_llm::{
    complete_structured, untrusted_block, CompletionRequest, LlmProvider, DATA_POLICY,
};
use attestmr_sandbox::Sandbox;
use regex::Regex;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::conventions::TestConventions;
use super::lint::lint;
use super::model::{criterion_text, req_slug, CriterionRef, DroppedTest, HiddenTest, TestLanguage};
use super::workspace::{outcomes, reached_stub, run_tests, write_stubs, write_tests, Outcome};
use crate::requirement::Requirement;
use crate::spec::Spec;

#[derive(Debug, thiserror::Error)]
pub enum HiddenError {
    #[error("model error: {0}")]
    Llm(#[from] attestmr_llm::LlmError),
    #[error("sandbox error: {0}")]
    Sandbox(#[from] attestmr_sandbox::SandboxError),
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("{0}")]
    Config(String),
    #[error("sealing failed: {0}")]
    Seal(String),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct DraftTests {
    pub tests: Vec<DraftTest>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct DraftTest {
    /// 1-based index of the acceptance criterion this test checks.
    pub criterion: usize,
    /// Short snake_case description, e.g. "rejects_overlapping_dates".
    pub slug: String,
    /// Complete test file content.
    pub code: String,
    /// Repository-relative path of the new test file. Required for tests in
    /// the project's own language; ignored for pytest and vitest.
    #[serde(default)]
    pub path: Option<String>,
}

static SLUG: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(r"^[a-z][a-z0-9_]{0,40}$").ok());

fn key(language: TestLanguage, requirement: &str, criterion: usize, slug: &str) -> String {
    match language {
        TestLanguage::Python => format!("test_{}_c{criterion}_{slug}", req_slug(requirement)),
        TestLanguage::TypeScript | TestLanguage::Native => {
            format!("{}_c{criterion}_{slug}", req_slug(requirement))
        }
    }
}

fn harness_doc(language: TestLanguage) -> &'static str {
    match language {
        TestLanguage::Python => "Use pytest. Import contract functions from their module (e.g. `from leave.service import submit_request`). \
            For HTTP endpoints use the `api` fixture: `status, body = api.post(\"/path\", json_body={...})` (also get, put, patch, delete). \
            For CLI commands use the `run_cli` fixture: `code, out, err = run_cli(\"export\", \"--format\", \"csv\")`.",
        TestLanguage::TypeScript => "Use vitest with globals (describe, it, expect; do not import vitest). Import contract functions from \
            `../<module path>` relative to the repository root. For HTTP endpoints `import { api } from \"./harness\"` and use \
            `const r = await api(\"POST\", \"/path\", body)` (r.status, r.body). For CLI commands `import { runCli } from \"./harness\"` and use \
            `runCli([\"export\"])` (code, stdout, stderr).",
        TestLanguage::Native => "Write each test as one complete new test file in the repository's own language and test framework, \
            described under the repository test conventions, and give its repository-relative `path`. Use the contract's types and \
            functions by their real names and packages; besides them, use only the test framework, the standard library and the \
            project's existing test dependencies. For HTTP endpoints, start the application the way the framework's own tests do \
            (e.g. @SpringBootTest with a random port, httptest in Go, WebApplicationFactory in .NET).",
    }
}

fn naming_rule(language: TestLanguage, requirement: &str) -> String {
    let r = req_slug(requirement);
    match language {
        TestLanguage::Python => format!(
            "The file must define exactly one test function named `test_{r}_c<criterion>_<slug>` using the same criterion and slug you return."
        ),
        TestLanguage::TypeScript => format!(
            "The file must contain exactly one `it(...)` whose title starts with `[{requirement} c<criterion>]`; the file is named `{r}_c<criterion>_<slug>.test.ts`."
        ),
        TestLanguage::Native => format!(
            "One file per test, at a new path, with a comment `[{requirement} c<criterion>]` naming the criterion it checks. Name the file and class after `{r}_c<criterion>_<slug>` in the language's own style (e.g. `Req001C2RejectsOverlapTest.java`, `req001_c2_rejects_overlap_test.go`)."
        ),
    }
}

fn system_prompt(language: TestLanguage) -> String {
    format!(
        "You write hidden acceptance tests for a requirement before any code exists. The developer will never see these tests; \
         they decide whether the requirement is delivered.\n\n{DATA_POLICY}\n\n\
         Rules:\n\
         - Write at least one test for every acceptance criterion, testing behaviour through the interface contract only.\n\
         - Prefer public functions and HTTP endpoints over implementation details. Do not import anything that is not in the contract, \
           the test framework or the standard library.\n\
         - No network access except through the harness, no sleeps over 1 second, no randomness without a fixed seed, \
           no reading files outside a fixtures directory, no skipped tests.\n\
         - Assert exact, specific values that follow from the requirement. A test that would pass against an empty implementation is useless.\n\
         - {}",
        harness_doc(language)
    )
}

fn user_prompt(spec: &Spec, req: &Requirement, conventions: &TestConventions) -> String {
    let criteria: String = req
        .acceptance_criteria
        .iter()
        .enumerate()
        .map(|(i, c)| format!("{}. {}\n", i + 1, criterion_text(c)))
        .collect();
    let contract: Vec<_> = spec
        .contract
        .items
        .iter()
        .filter(|i| i.requirements().contains(&req.id) || i.requirements().is_empty())
        .collect();
    let contract = if contract.is_empty() {
        serde_json::to_string_pretty(&spec.contract).unwrap_or_default()
    } else {
        serde_json::to_string_pretty(&contract).unwrap_or_default()
    };
    let requirement = format!(
        "{} — {}\n{}\nAcceptance criteria:\n{criteria}{}",
        req.id,
        req.title_en,
        req.statement,
        spec.non_goals
            .iter()
            .map(|g| format!("Non-goal: {g}\n"))
            .collect::<String>()
    );
    format!(
        "{}\n\nRequirement:\n{}\n\nInterface contract:\n{}\n\nRepository test conventions: framework {}, shared fixtures {:?}.\n\n{}",
        naming_rule(conventions.language, &req.id),
        untrusted_block("approved requirement", &requirement),
        untrusted_block("interface contract", &contract),
        conventions.repo_framework.as_deref().unwrap_or("unknown"),
        conventions.fixture_names,
        "Return the tests as JSON."
    )
}

/// Checks a drafted test's shape and tags; returns the test or why it is unusable.
fn accept(language: TestLanguage, req: &Requirement, d: &DraftTest) -> Result<HiddenTest, String> {
    if d.criterion == 0 || d.criterion > req.acceptance_criteria.len() {
        return Err(format!("criterion {} does not exist", d.criterion));
    }
    if !SLUG.as_ref().is_some_and(|re| re.is_match(&d.slug)) {
        return Err(format!("slug {:?} must be snake_case", d.slug));
    }
    let key = key(language, &req.id, d.criterion, &d.slug);
    let tagged = match language {
        TestLanguage::Python => d.code.contains(&format!("def {key}(")),
        TestLanguage::TypeScript | TestLanguage::Native => {
            d.code.contains(&format!("[{} c{}]", req.id, d.criterion))
        }
    };
    if !tagged {
        return Err(format!("the test is not named/tagged as required ({key})"));
    }
    let path = match language {
        TestLanguage::Native => match d.path.as_deref() {
            Some(p) if crate::native::safe_path(p) => Some(p.to_owned()),
            Some(p) => return Err(format!("the path {p:?} is not inside the repository")),
            None => return Err("a test in the project's language needs a `path`".into()),
        },
        _ => None,
    };
    Ok(HiddenTest {
        key,
        requirement: req.id.clone(),
        criterion: d.criterion,
        code: d.code.clone(),
        path,
    })
}

pub struct AuthorContext<'a> {
    pub provider: &'a dyn LlmProvider,
    /// Checks each validated test against its criterion before sealing.
    pub judge: Option<&'a dyn LlmProvider>,
    pub sandbox: &'a dyn Sandbox,
    pub sandbox_config: &'a SandboxConfig,
    pub conventions: &'a TestConventions,
    /// For `Native` tests: the project's runner and a checkout of the base
    /// branch, where every test must fail before the change.
    pub native: Option<NativeAuthoring<'a>>,
}

pub struct NativeAuthoring<'a> {
    pub runner: &'a crate::native::NativeProofs,
    pub base: &'a std::path::Path,
}

pub struct Authored {
    pub tests: Vec<HiddenTest>,
    pub dropped: Vec<DroppedTest>,
    pub unverified: Vec<CriterionRef>,
}

/// Writes, lints and stub-validates tests for every requirement. A test that
/// fails a check is regenerated once with the problem; if it still fails, it
/// is dropped with a note.
pub async fn author_suite(spec: &Spec, ctx: &AuthorContext<'_>) -> Result<Authored, HiddenError> {
    let language = ctx.conventions.language;
    let mut candidates: Vec<(HiddenTest, &Requirement)> = Vec::new();
    let mut dropped = Vec::new();
    for req in &spec.requirements {
        let request = CompletionRequest::new(Role::TestAuthor)
            .system(system_prompt(language))
            .user(user_prompt(spec, req, ctx.conventions));
        let drafts = complete_structured::<DraftTests>(ctx.provider, request)
            .await?
            .value;
        for d in drafts.tests {
            match accept(language, req, &d) {
                Ok(t) if !candidates.iter().any(|(c, _)| c.key == t.key) => {
                    candidates.push((t, req))
                }
                Ok(t) => dropped.push(DroppedTest {
                    key: t.key,
                    requirement: req.id.clone(),
                    criterion: d.criterion,
                    reason: "duplicate test name".into(),
                }),
                Err(reason) => dropped.push(DroppedTest {
                    key: format!("{}_c{}_{}", req_slug(&req.id), d.criterion, d.slug),
                    requirement: req.id.clone(),
                    criterion: d.criterion,
                    reason,
                }),
            }
        }
    }

    // First pass: every candidate; second pass: only regenerated ones.
    let mut problems = check(
        spec,
        ctx,
        &candidates.iter().map(|(t, _)| t).collect::<Vec<_>>(),
    )
    .await?;
    let mut regenerated = Vec::new();
    for (test, req) in &candidates {
        if let Some(problem) = problems.get(&test.key) {
            match regenerate(spec, ctx, req, test, problem).await {
                Ok(new) => regenerated.push((new, *req)),
                Err(reason) => dropped.push(DroppedTest {
                    key: test.key.clone(),
                    requirement: req.id.clone(),
                    criterion: test.criterion,
                    reason: format!("{problem}; regeneration failed: {reason}"),
                }),
            }
        }
    }
    let second = check(
        spec,
        ctx,
        &regenerated.iter().map(|(t, _)| t).collect::<Vec<_>>(),
    )
    .await?;
    let mut tests = Vec::new();
    for (t, _) in candidates {
        if !problems.contains_key(&t.key) {
            tests.push(t);
        }
    }
    for (t, req) in regenerated {
        match second.get(&t.key) {
            None => tests.push(t),
            Some(problem) => dropped.push(DroppedTest {
                key: t.key.clone(),
                requirement: req.id.clone(),
                criterion: t.criterion,
                reason: format!("still invalid after regeneration: {problem}"),
            }),
        }
    }
    problems.clear();
    tests.sort_by(|a, b| a.key.cmp(&b.key));

    let unverified = spec
        .requirements
        .iter()
        .flat_map(|r| {
            r.acceptance_criteria
                .iter()
                .enumerate()
                .filter_map(|(i, c)| {
                    let covered = tests
                        .iter()
                        .any(|t| t.requirement == r.id && t.criterion == i + 1);
                    (!covered).then(|| CriterionRef {
                        requirement: r.id.clone(),
                        criterion: i + 1,
                        text: criterion_text(c),
                    })
                })
        })
        .collect();
    Ok(Authored {
        tests,
        dropped,
        unverified,
    })
}

/// Lints and runs `tests` against the stubs; returns the problem for each bad test.
async fn check(
    spec: &Spec,
    ctx: &AuthorContext<'_>,
    tests: &[&HiddenTest],
) -> Result<std::collections::BTreeMap<String, String>, HiddenError> {
    let language = ctx.conventions.language;
    let mut problems = std::collections::BTreeMap::new();
    let mut runnable = Vec::new();
    for t in tests {
        let issues = lint(language, &t.code);
        if issues.is_empty() {
            runnable.push(*t);
        } else {
            problems.insert(t.key.clone(), format!("lint: {}", issues.join("; ")));
        }
    }
    if runnable.is_empty() {
        return Ok(problems);
    }
    if language == TestLanguage::Native {
        check_native(spec, ctx, &runnable, &mut problems).await?;
    } else {
        check_against_stubs(spec, ctx, &runnable, &mut problems).await?;
    }
    if let Some(judge) = ctx.judge {
        let passed: Vec<&HiddenTest> = runnable
            .iter()
            .copied()
            .filter(|t| !problems.contains_key(&t.key))
            .collect();
        for t in passed {
            if let Some(reason) = judge_test(judge, spec, t).await? {
                problems.insert(t.key.clone(), format!("judge: {reason}"));
            }
        }
    }
    Ok(problems)
}

/// The last part of every name in the contract (`orders.service.total` is
/// `total`), to recognise a compile error caused by the missing feature.
fn contract_names(spec: &Spec) -> Vec<String> {
    fn walk(v: &serde_json::Value, out: &mut Vec<String>) {
        match v {
            serde_json::Value::Object(m) => {
                for (k, x) in m {
                    if k == "name" {
                        if let Some(n) = x.as_str() {
                            let last = n.rsplit(['.', ':', '/', '#']).next().unwrap_or(n);
                            if last.len() >= 3 {
                                out.push(last.to_owned());
                            }
                        }
                    }
                    walk(x, out);
                }
            }
            serde_json::Value::Array(a) => a.iter().for_each(|x| walk(x, out)),
            _ => {}
        }
    }
    let mut out = Vec::new();
    walk(
        &serde_json::to_value(&spec.contract).unwrap_or_default(),
        &mut out,
    );
    out
}

/// Without stubs in the project's language, a test must fail on the base
/// branch: by assertion, or by not compiling because a contract name does
/// not exist yet. One that passes there checks nothing new.
async fn check_native(
    spec: &Spec,
    ctx: &AuthorContext<'_>,
    tests: &[&HiddenTest],
    problems: &mut std::collections::BTreeMap<String, String>,
) -> Result<(), HiddenError> {
    use crate::native::{Revision, RunOutcome};
    let native = ctx
        .native
        .as_ref()
        .ok_or_else(|| HiddenError::Config("no test runner for the project's language".into()))?;
    let names = contract_names(spec);
    for t in tests {
        let Some(path) = t.path.as_deref() else {
            problems.insert(t.key.clone(), "no path".into());
            continue;
        };
        let outcome = native
            .runner
            .run_test(
                native.base,
                Revision::Base,
                path,
                &t.code,
                ctx.sandbox,
                ctx.sandbox_config,
            )
            .await;
        let problem = match outcome {
            RunOutcome::Reproduced => None,
            // Every missing name must be one the contract promises.
            RunOutcome::SyntaxError(m) if m.starts_with(crate::native::MISSING_PREFIX) => {
                let missing: Vec<&str> = m[crate::native::MISSING_PREFIX.len()..].split(", ").collect();
                let unknown: Vec<&str> = missing
                    .iter()
                    .filter(|x| !names.iter().any(|n| n == *x))
                    .copied()
                    .collect();
                (!unknown.is_empty()).then(|| {
                    format!(
                        "fails on the base branch because it uses {}, which neither the code nor the contract has",
                        unknown.join(", ")
                    )
                })
            }
            RunOutcome::SyntaxError(m) if names.iter().any(|n| m.contains(n.as_str())) => None,
            RunOutcome::SyntaxError(m) => Some(format!(
                "does not compile on the base branch for a reason other than the missing feature: {m}"
            )),
            RunOutcome::NotReproduced => Some(
                "passes on the base branch before any change, so it checks nothing new".to_owned(),
            ),
            RunOutcome::Other(m)
                if m.starts_with("installing dependencies failed") || m.starts_with("the build failed") =>
            {
                return Err(HiddenError::Config(format!("the base branch cannot be prepared: {m}")));
            }
            other => Some(other.invalid().unwrap_or_default()),
        };
        if let Some(p) = problem {
            problems.insert(t.key.clone(), p);
        }
    }
    Ok(())
}

/// Runs Python and TypeScript tests against generated stubs of the contract.
async fn check_against_stubs(
    spec: &Spec,
    ctx: &AuthorContext<'_>,
    runnable: &[&HiddenTest],
    problems: &mut std::collections::BTreeMap<String, String>,
) -> Result<(), HiddenError> {
    let language = ctx.conventions.language;
    let dir = tempfile::tempdir()?;
    let plan = write_stubs(dir.path(), language, &spec.contract)?;
    write_tests(dir.path(), language, runnable)?;
    let (out, junit) =
        run_tests(ctx.sandbox, ctx.sandbox_config, language, dir.path(), &plan).await?;
    if junit.is_none() && !out.success() && out.stdout.is_empty() && out.stderr.contains("pip") {
        return Err(HiddenError::Config(format!(
            "could not install the test framework: {}",
            out.stderr.trim()
        )));
    }
    for (key, outcome) in outcomes(junit.as_deref(), runnable, language) {
        let problem = match outcome {
            Outcome::Failed { message } if reached_stub(&message) => None,
            Outcome::Failed { message } => Some(format!("fails against the stub for a reason other than the missing implementation: {message}")),
            Outcome::Passed => Some("passes against an empty stub implementation, so it checks nothing".to_owned()),
            Outcome::Error { message } => Some(format!("does not compile or import against the contract: {message}")),
            Outcome::Skipped => Some("is skipped".to_owned()),
        };
        if let Some(p) = problem {
            problems.insert(key, p);
        }
    }
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct TestJudgement {
    /// True when the test checks the criterion's outcome as written.
    pub faithful: bool,
    /// When not faithful: what the test checks instead, in one sentence.
    pub reason: String,
}

const JUDGE_SYSTEM: &str = "You review one acceptance test before it is sealed. Decide whether it \
checks the acceptance criterion as written: the outcome in its \"then\" part, under its \"given\" \
and \"when\" conditions. Not faithful: it checks a different or weaker outcome, asserts nothing \
meaningful, hard-codes an implementation detail the criterion does not ask for, or contradicts the \
criterion. Style and naming do not matter. Answer as JSON.";

/// `Some(reason)` when the judge finds the test does not check its criterion.
async fn judge_test(
    judge: &dyn LlmProvider,
    spec: &Spec,
    t: &HiddenTest,
) -> Result<Option<String>, HiddenError> {
    let Some(req) = spec.requirements.iter().find(|r| r.id == t.requirement) else {
        return Ok(None);
    };
    let Some(criterion) = req.acceptance_criteria.get(t.criterion.saturating_sub(1)) else {
        return Ok(None);
    };
    let request = CompletionRequest::new(Role::Judge)
        .system(format!("{JUDGE_SYSTEM}\n\n{DATA_POLICY}"))
        .user(format!(
            "{}\n\n{}\n\n{}",
            untrusted_block(
                "requirement",
                &format!("{} {}: {}", req.id, req.title_en, req.statement)
            ),
            untrusted_block("acceptance criterion", &criterion_text(criterion)),
            untrusted_block("test", &t.code)
        ));
    let j = complete_structured::<TestJudgement>(judge, request)
        .await?
        .value;
    Ok((!j.faithful).then(|| {
        let r = j.reason.trim();
        if r.is_empty() {
            "does not check the criterion".to_owned()
        } else {
            r.chars().take(300).collect()
        }
    }))
}

async fn regenerate(
    spec: &Spec,
    ctx: &AuthorContext<'_>,
    req: &Requirement,
    test: &HiddenTest,
    problem: &str,
) -> Result<HiddenTest, String> {
    let language = ctx.conventions.language;
    let request = CompletionRequest::new(Role::TestAuthor)
        .system(system_prompt(language))
        .user(format!(
            "{}\n\nThis test for criterion {} was rejected:\n{}\n\nProblem:\n{}\n\nReturn one corrected test for criterion {} as JSON (tests list with one entry).",
            user_prompt(spec, req, ctx.conventions),
            test.criterion,
            untrusted_block("rejected test", &test.code),
            untrusted_block("validation output", problem),
            test.criterion
        ));
    let drafts = complete_structured::<DraftTests>(ctx.provider, request)
        .await
        .map_err(|e| e.to_string())?
        .value;
    let d = drafts
        .tests
        .into_iter()
        .find(|d| d.criterion == test.criterion)
        .ok_or("no test for that criterion")?;
    let mut t = accept(language, req, &d)?;
    // Keep the original key so the second pass reports against the same name.
    if t.key != test.key {
        t.code = t.code.replace(&t.key, &test.key);
        t.key = test.key.clone();
    }
    Ok(t)
}
