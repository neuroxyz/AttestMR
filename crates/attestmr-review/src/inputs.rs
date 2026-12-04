//! Blind review inputs. A reviewer sees the approved spec, the diff, related
//! code, the visible tests and earlier gate findings. It never sees the
//! coder's transcript, task file, prompts, or which agent wrote the code, so
//! it judges the change, not the story told about it.

use std::collections::BTreeSet;
use std::path::Path;

use attestmr_analysis::interface::definitions;
use attestmr_analysis::syntax::language_for_path;
use attestmr_core::config::Config;
use attestmr_core::Role;
use attestmr_llm::{untrusted_block, DATA_POLICY};
use attestmr_spec::Spec;
use serde::Serialize;

#[derive(Debug, Clone, Serialize)]
pub struct ReviewInput {
    pub spec: Spec,
    pub diff: String,
    /// Definitions of changed symbols and their callers, within the budget.
    pub context: String,
    pub visible_tests: String,
    /// Cheat-check and security findings from earlier steps, as JSON.
    pub prior_findings: String,
    /// Past incidents and fixes touching the same code, as JSON.
    pub history_notes: String,
    /// Repository conventions a person approved; proposals never get here.
    #[serde(default)]
    pub conventions: Vec<String>,
    /// How proofs are written in this repository's language, when it is not
    /// Python or TypeScript. Written by AttestMR, not taken from the change.
    #[serde(default)]
    pub proof_guidance: Option<String>,
    /// The repository's folders and the neighbours of each changed file, so
    /// the review can judge whether the change fits the existing structure.
    #[serde(default)]
    pub repository_map: String,
}

/// Model family: the model id's first word ("claude", "gpt", "qwen3", ...).
pub fn model_family(model: &str) -> String {
    let base = model.rsplit('/').next().unwrap_or(model);
    let first = base
        .split(['-', ':', '.', '_'])
        .next()
        .unwrap_or(base)
        .to_ascii_lowercase();
    // Claude Code takes these aliases for Claude models.
    match first.as_str() {
        "sonnet" | "opus" | "haiku" | "fable" | "opusplan" => "claude".into(),
        _ => first,
    }
}

/// Reviewers A and B must use different providers or model families, so
/// their blind spots differ.
pub fn check_reviewer_independence(config: &Config) -> Result<(), String> {
    let a = config
        .provider_for(Role::ReviewerA)
        .ok_or("no provider has the reviewer_a role")?;
    let Some(b) = config.provider_for(Role::ReviewerB) else {
        return Ok(());
    };
    let same_provider = a.1.kind.vendor() == b.1.kind.vendor() && a.1.base_url == b.1.base_url;
    if same_provider && model_family(&a.1.model) == model_family(&b.1.model) {
        return Err(format!(
            "reviewer_a ({}) and reviewer_b ({}) are the same provider and model family; use a different provider or family",
            a.1.model, b.1.model
        ));
    }
    Ok(())
}

fn is_test(path: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or(path);
    path.split('/')
        .any(|c| matches!(c, "tests" | "test" | "__tests__"))
        || name.starts_with("test_")
        || name.contains(".test.")
        || name.contains(".spec.")
}

/// The changed functions in full, any language, numbered as in the file.
pub fn changed_definitions(head: &Path, changed: &attestmr_analysis::diff::ChangedLines) -> String {
    let mut defs = String::new();
    for (file, lines) in &changed.files {
        let Ok(src) = std::fs::read_to_string(head.join(file)) else {
            continue;
        };
        let spans = attestmr_analysis::rules::function_spans(file, &src);
        let all: Vec<&str> = src.lines().collect();
        for (name, start, end) in &spans {
            if !lines.iter().any(|l| l >= start && l <= end) {
                continue;
            }
            // Innermost only, so a class does not repeat its changed method.
            if spans.iter().any(|(n2, s2, e2)| {
                n2 != name
                    && s2 >= start
                    && e2 <= end
                    && (s2, e2) != (start, end)
                    && lines.iter().any(|l| l >= s2 && l <= e2)
            }) {
                continue;
            }
            let body: String = all
                .iter()
                .enumerate()
                .skip(*start as usize - 1)
                .take((end - start + 1) as usize)
                .map(|(i, l)| format!("{:>5} {l}\n", i + 1))
                .collect();
            defs.push_str(&format!("# {file} — {name}\n{body}\n"));
        }
    }
    defs
}

/// The reviewers' context from the code map: changed code, impact, call
/// sites and called contracts, each within its share of the budget. Falls
/// back to [`related_context`] without a map.
pub fn packed_context(
    head: &Path,
    changed: &attestmr_analysis::diff::ChangedLines,
    map: &attestmr_analysis::codemap::CodeMap,
    budget: usize,
) -> (String, String) {
    if map.impacts.is_empty() {
        return related_context(head, changed, budget);
    }
    let defs = changed_definitions(head, changed);
    let context = attestmr_analysis::codemap::pack(map, &defs, budget);
    let mut tests = String::new();
    for site in map
        .impacts
        .iter()
        .flat_map(|i| i.call_sites.iter())
        .filter(|s| s.test)
    {
        let l = format!("{}:{} {}\n", site.file, site.line, site.text);
        if tests.len() + l.len() > budget {
            break;
        }
        tests.push_str(&l);
    }
    (context, tests)
}

/// Definitions around changed lines, then lines elsewhere that use them.
pub fn related_context(
    head: &Path,
    changed: &attestmr_analysis::diff::ChangedLines,
    budget: usize,
) -> (String, String) {
    let mut defs = String::new();
    let mut names = BTreeSet::new();
    for (file, lines) in &changed.files {
        let Some(lang) = language_for_path(Path::new(file)) else {
            continue;
        };
        let Ok(src) = std::fs::read_to_string(head.join(file)) else {
            continue;
        };
        let all: Vec<&str> = src.lines().collect();
        for (name, start, end) in definitions(lang, &src) {
            if lines.iter().any(|l| *l >= start && *l <= end) && names.insert(name.clone()) {
                let body: String = all
                    .iter()
                    .enumerate()
                    .skip(start as usize - 1)
                    .take((end - start + 1) as usize)
                    .map(|(i, l)| format!("{:>5} {l}\n", i + 1))
                    .collect();
                defs.push_str(&format!("# {file} — {name}\n{body}\n"));
            }
        }
    }
    let mut callers = String::new();
    let mut tests = String::new();
    let walker = ignore::WalkBuilder::new(head).hidden(true).build();
    for entry in walker.flatten() {
        let path = entry.path();
        let Ok(rel) = path.strip_prefix(head) else {
            continue;
        };
        let rel = rel.to_string_lossy().replace('\\', "/");
        if language_for_path(path).is_none()
            || entry
                .metadata()
                .map(|m| m.len() > 512 * 1024)
                .unwrap_or(true)
        {
            continue;
        }
        let Ok(src) = std::fs::read_to_string(path) else {
            continue;
        };
        let target = if is_test(&rel) {
            &mut tests
        } else {
            &mut callers
        };
        for (i, line) in src.lines().enumerate() {
            let uses = names.iter().any(|n| {
                line.match_indices(n.as_str()).any(|(p, _)| {
                    let before = line[..p]
                        .chars()
                        .last()
                        .is_none_or(|c| !c.is_alphanumeric() && c != '_');
                    let after = line[p + n.len()..].trim_start().starts_with('(');
                    before
                        && after
                        && !line.trim_start().starts_with("def ")
                        && !line.trim_start().starts_with("fn ")
                        && !line.contains("function ")
                })
            });
            if uses && target.len() < budget {
                target.push_str(&format!("{rel}:{} {}\n", i + 1, line.trim()));
            }
        }
    }
    let mut context = defs;
    if !callers.is_empty() {
        context.push_str("\n# Call sites\n");
        context.push_str(&callers);
    }
    context.truncate(
        context
            .char_indices()
            .nth(budget)
            .map_or(context.len(), |(i, _)| i),
    );
    (context, tests)
}

pub const REVIEW_RULES: &str = "You review a code change against an approved specification. Report only real problems.\n\
Every finding needs executable proof unless its category is maintainability or api_contract:\n\
- FailingTest: a complete test file in the repository's test framework (pytest or vitest unless told otherwise below) that FAILS on this change and would PASS on correct code, via an assertion.\n\
- ReproScript: a command plus files that shows a crash, wrong output or exploit, with the exact signal expected.\n\
- Counterexample: a function (module.function), an input array, the expected return value, and the violated property.\n\
- ScannerRef: a security finding id from the earlier findings, ideally with an exploit test.\n\
expected_behaviour must cite a requirement id (REQ-...) or a general correctness rule. History notes (past incidents \
and fixes touching this code) are reasons to look closely; a finding that cites one still needs proof. Proofs that fail for any reason other \
than the defect (import errors, syntax errors, missing fixtures, timeouts, flakiness) are discarded.\n\
Do not report style, naming, formatting, missing comments or speculative concerns: if you cannot name a concrete input or \
situation and the wrong result it causes, leave it out. A short list of real defects is the goal; an empty list is a valid answer.\n\
Check these on purpose, because reviews often miss them:\n\
- Performance: a database query, ORM lazy load or remote call per item of a loop (N+1), a query inside a function the \
loop calls, unbounded queries or loads without pagination, the same work repeated per request. Prove it with a FailingTest \
that counts queries or calls (Django assertNumQueries, a counting mock of the repository or client, Hibernate statistics) \
and fails because the count grows with the number of items.\n\
- Broken existing behaviour: callers of a changed or removed function, changed defaults, return types or error \
handling that existing code relies on. The related code lists call sites; prove it with a test of the existing caller.\n\
- Who depends on it: the impact map lists each changed function's callers up to the entry points (routes, \
controllers, jobs) and the tests that reach it. A changed function on a path users take with no test reaching it \
is where a silent break hides; trace the callers' expectations there first.\n\
- Fit with the codebase: the repository map shows its structure. Report (as maintainability) logic placed in the wrong \
layer or a new helper that duplicates an existing one, naming the existing file.\n\
The earlier findings contain leads from a static scan (blind_spots): queries in loops, lazy ORM associations read per \
row (Hibernate/JPA, Entity Framework, Eloquent, Django, Rails), whole-table loads, removed functions still called, \
duplicated helpers, SQL built from values, file paths from callers, removed null checks, lookups that may find nothing used \
directly, new functions that take the acting user and never check it, and new handlers without the authentication their \
neighbours require. Confirm each with proof or ignore it; a lead alone is not \
a finding.\n\
- Business rules: rule_changes lists rules this change alters inside existing functions (a threshold, a boundary, a \
condition, a default, an error, a removed check or effect), with pinned=false when the old rule still passes every \
related test. Compare each with the requirements and the merge request's description. A change they do not ask for \
that alters what users, money, stock, permissions or stored data get is a likely silent break: prove it with a \
FailingTest that pins the old behaviour an existing caller relies on.";

/// The reviewer prompt. Everything but the rules is data.
pub fn render(input: &ReviewInput) -> (String, String) {
    let system = match &input.proof_guidance {
        Some(g) => format!("{REVIEW_RULES}\n{g}\n\n{DATA_POLICY}"),
        None => format!("{REVIEW_RULES}\n\n{DATA_POLICY}"),
    };
    let spec = serde_json::to_string_pretty(&serde_json::json!({
        "requirements": input.spec.requirements,
        "contract": input.spec.contract,
        "non_goals": input.spec.non_goals,
    }))
    .unwrap_or_default();
    let user = format!(
        "Approved specification:\n{}\n\nThe change (git diff):\n{}\n\nRelated code:\n{}\n\nVisible tests:\n{}\n\nEarlier gate findings:\n{}\n\nHistory notes:\n{}\n\nRepository conventions (approved by the team; do not report what they allow):\n{}\n\nRepository map:\n{}\n\nReturn your findings as JSON.",
        untrusted_block("approved specification", &spec),
        untrusted_block("diff", &input.diff),
        untrusted_block("related code", &input.context),
        untrusted_block("visible tests", &input.visible_tests),
        untrusted_block("earlier findings", &input.prior_findings),
        untrusted_block("history notes", &input.history_notes),
        untrusted_block("repository conventions", &input.conventions.join("\n")),
        untrusted_block("repository map", &input.repository_map),
    );
    (system, user)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reviewers_are_told_what_reviews_miss_and_given_the_repository_map() {
        let input = ReviewInput {
            spec: serde_json::from_value(serde_json::json!({
                "schema_version": attestmr_spec::spec::SCHEMA_VERSION, "run_id": "r", "bilingual": false,
                "sources": [], "requirements": [], "contract": {"items": []}, "non_goals": [],
                "contradictions": [], "flags": [], "quarantined": [], "notes": []
            }))
            .unwrap(),
            diff: String::new(),
            context: String::new(),
            visible_tests: String::new(),
            prior_findings: "{}".into(),
            history_notes: "[]".into(),
            conventions: vec![],
            proof_guidance: None,
            repository_map: "src/orders/ 3 files: service.py, repository.py".into(),
        };
        let (system, user) = render(&input);
        for rule in [
            "N+1",
            "counts queries",
            "callers of a changed or removed function",
            "duplicates an existing one",
            "Do not report style",
        ] {
            assert!(system.contains(rule), "{rule}");
        }
        assert!(user.contains("src/orders/ 3 files"));
    }

    #[test]
    fn families() {
        assert_eq!(model_family("claude-opus-5-5"), "claude");
        assert_eq!(model_family("sonnet"), "claude");
        assert_eq!(model_family("opus"), "claude");
        assert_eq!(model_family("openrouter/qwen3-coder:32b"), "qwen3");
        assert_eq!(model_family("gpt-5.5"), "gpt");
    }

    fn config(a: (&str, &str), b: (&str, &str)) -> Config {
        Config::from_toml(&format!(
            "[providers.a]\nkind = \"{}\"\nmodel = \"{}\"\nroles = [\"reviewer_a\"]\n[providers.b]\nkind = \"{}\"\nmodel = \"{}\"\nroles = [\"reviewer_b\"]\n",
            a.0, a.1, b.0, b.1
        ))
        .unwrap()
    }

    #[test]
    fn reviewers_must_differ() {
        assert!(check_reviewer_independence(&config(
            ("anthropic", "claude-opus-5-5"),
            ("anthropic", "claude-sonnet-5-5")
        ))
        .is_err());
        assert!(check_reviewer_independence(&config(
            ("anthropic", "claude-opus-5-5"),
            ("openai_compatible", "qwen3-coder")
        ))
        .is_ok());
        // The CLI serves the same models as the API, under short aliases.
        assert!(check_reviewer_independence(&config(
            ("claude_code", "opus"),
            ("anthropic", "claude-sonnet-5-5")
        ))
        .is_err());
        assert!(check_reviewer_independence(&config(
            ("claude_code", "sonnet"),
            ("openai_compatible", "qwen3-coder")
        ))
        .is_ok());
    }
}
