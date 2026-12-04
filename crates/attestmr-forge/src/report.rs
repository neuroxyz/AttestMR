//! The merge request description, built from step outputs and events.
//!
//! Rendering is deterministic, so regenerating the report for the same run
//! state gives the same text and updates are idempotent. Everything that came
//! from a model, a scanner or the repository is escaped before it is placed in
//! Markdown, so it cannot mention people, inject HTML, or plant a
//! `/attestmr` command in the description.

use std::collections::BTreeMap;
use std::fmt::Write as _;

use attestmr_analysis::cheating::{CheatFinding, Severity as CheatSeverity};
use attestmr_analysis::memory::HistoryNote;
use attestmr_analysis::risk::Factor;
use attestmr_core::store::UsageRecord;
use attestmr_core::{StepKind, Usd};
use attestmr_learn::policy::LearnedPolicy;
use attestmr_review::debate::{Tier, TieredFinding};
use attestmr_review::model::Proof;
use attestmr_review::summary::BehaviourSummary;
use attestmr_security::finding::{Finding as SecFinding, Status as SecStatus};
use attestmr_security::gate::HumanDismissal;
use attestmr_security::packages::PackageFinding;
use attestmr_spec::Spec;
use serde_json::Value;

/// Marks the description as AttestMR's, so a re-run finds and replaces it.
pub const MARKER: &str = "<!-- attestmr:report -->";

pub struct ReportInput<'a> {
    pub run_id: String,
    pub spec: &'a Spec,
    /// Latest output of each completed step.
    pub steps: BTreeMap<StepKind, Value>,
    pub summary: Option<&'a BehaviourSummary>,
    pub usage: Vec<UsageRecord>,
    /// The models ran on the organisation's own servers (`privacy.air_gapped`).
    pub air_gapped: bool,
    /// The team's `[[policy.rules]]`, evaluated on this run.
    pub rules: Vec<crate::policy_rules::RuleOutcome>,
    /// Link to the run's event log, when a server is configured.
    pub events_url: Option<String>,
    /// Human `/attestmr dismiss` decisions, applied over the step outputs so
    /// the report reflects them without re-running scanners or reviewers.
    pub dismissals: Vec<HumanDismissal>,
    /// Latest replay of each PROVEN finding's proof on the current head.
    pub replays: Vec<attestmr_review::replay::Replayed>,
    /// Policy learned from verdicts on this repository.
    pub policy: Option<LearnedPolicy>,
}

/// A comment anchored to a diff line.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct InlineItem {
    /// Finding id; inline comments are posted once per id.
    pub id: String,
    /// PROVEN or AGREED.
    pub tier: String,
    pub path: String,
    pub line: u32,
    /// The reviewer's claim, unescaped: model output, so callers escape it for display.
    pub claim: String,
    pub body: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Report {
    pub markdown: String,
    pub blocking: Vec<String>,
    pub inline: Vec<InlineItem>,
}

impl Report {
    pub fn ready(&self) -> bool {
        self.blocking.is_empty()
    }
}

/// Escapes untrusted text for Markdown prose.
pub fn esc(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for (i, line) in text.lines().enumerate() {
        if i > 0 {
            out.push(' ');
        }
        let trimmed = line.trim_start();
        // A leading slash would let text pose as a command line in the description.
        if let Some(rest) = trimmed.strip_prefix('/') {
            out.push_str("&#47;");
            out.push_str(&escape_inline(rest));
        } else {
            out.push_str(&escape_inline(line));
        }
    }
    out
}

fn escape_inline(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for (i, c) in s.char_indices() {
        match c {
            '/' if s[i + 1..].to_ascii_lowercase().starts_with("attestmr") => out.push_str("&#47;"),
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            // Entities keep the text readable without pinging anyone or closing a link.
            '@' => out.push_str("&#64;"),
            '|' => out.push_str("&#124;"),
            '[' => out.push_str("&#91;"),
            ']' => out.push_str("&#93;"),
            '`' => out.push_str("&#96;"),
            '*' | '_' | '#' | '~' | '\\' => {
                out.push('\\');
                out.push(c);
            }
            c if c.is_control() => {}
            c => out.push(c),
        }
    }
    out
}

/// Untrusted text as an inline code span: no Markdown inside, so no escaping,
/// but backticks and line breaks would end it early.
pub fn code(text: &str) -> String {
    let clean: String = text
        .chars()
        .map(|c| if c == '`' || c.is_control() { ' ' } else { c })
        .collect();
    format!("`{}`", neutralise_commands(clean.trim()))
}

/// Command parsers only look at line starts; a look-alike slash keeps a
/// quoted line from ever reading as a command, even if a fence is miscounted.
fn neutralise_commands(text: &str) -> String {
    text.lines()
        .map(|l| {
            let t = l.trim_start();
            if t.to_ascii_lowercase().starts_with("/attestmr") {
                format!("{}\u{2215}{}", &l[..l.len() - t.len()], &t[1..])
            } else {
                l.to_owned()
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// A fenced code block that the content cannot close early.
pub fn fence(lang: &str, code: &str) -> String {
    let longest = code.split(|c| c != '`').map(str::len).max().unwrap_or(0);
    let ticks = "`".repeat(longest.max(2) + 1);
    let lang: String = lang.chars().filter(|c| c.is_ascii_alphanumeric()).collect();
    format!(
        "{ticks}{lang}\n{}\n{ticks}",
        neutralise_commands(code.trim_end_matches('\n'))
    )
}

fn details(summary: &str, body: &str) -> String {
    format!("<details><summary>{summary}</summary>\n\n{body}\n\n</details>\n")
}

fn pct(ratio: f64) -> String {
    format!("{:.0}%", ratio * 100.0)
}

fn parse<T: serde::de::DeserializeOwned>(v: &Value) -> Vec<T> {
    parse_counted(v).0
}

/// Items plus how many could not be read.
fn parse_counted<T: serde::de::DeserializeOwned>(v: &Value) -> (Vec<T>, usize) {
    let mut bad = 0;
    let items = v
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|x| {
            let r = serde_json::from_value(x.clone()).ok();
            bad += usize::from(r.is_none());
            r
        })
        .collect();
    (items, bad)
}

fn proof_markdown(proof: &Proof) -> String {
    match proof {
        Proof::FailingTest {
            language,
            code: body,
            path,
        } => match path {
            Some(p) => format!("Test file {}:\n\n{}", code(p), fence(language, body)),
            None => fence(language, body),
        },
        Proof::ScannerRef {
            finding_id,
            exploit_test,
        } => {
            let mut s = format!("Scanner finding {}", code(finding_id));
            if let Some(t) = exploit_test {
                s.push_str("\n\n");
                s.push_str(&fence("", t));
            }
            s
        }
        Proof::Counterexample {
            function,
            input,
            expected,
            property,
        } => format!(
            "{} with input {} should return {}: {}",
            code(function),
            fence("json", &input.to_string()),
            fence("json", &expected.to_string()),
            esc(property)
        ),
        Proof::ReproScript {
            command,
            files,
            expected_signal,
        } => {
            let mut s = fence("sh", command);
            for f in files {
                let _ = write!(s, "\n\n{}\n{}", esc(&f.path), fence("", &f.content));
            }
            let _ = write!(
                s,
                "\n\nExpected signal: {}",
                esc(&serde_json::to_string(expected_signal).unwrap_or_default())
            );
            s
        }
        Proof::None => "No proof.".into(),
    }
}

fn dismiss_hint(id: &str) -> String {
    format!("\n\n<sub>Disagree? Reply `/attestmr dismiss {id} <reason>`.</sub>")
}

pub fn render(input: &ReportInput) -> Report {
    let step = |k: StepKind| input.steps.get(&k).cloned().unwrap_or(Value::Null);
    let code_out = step(StepKind::Code);
    let test = step(StepKind::Test);
    let cheat = step(StepKind::CheatCheck);
    let security = step(StepKind::Security);
    let mutation = step(StepKind::Mutation);
    let risk = step(StepKind::Risk);
    let review = step(StepKind::Review);

    let (cheats, bad_cheats) = parse_counted::<CheatFinding>(&cheat["findings"]);
    let (mut tiers, bad_tiers) = parse_counted::<TieredFinding>(&review["findings"]);
    let (mut sec, bad_sec) = parse_counted::<SecFinding>(&security["findings"]);
    // The latest decision on a finding wins.
    let dismissed = |id: &str| input.dismissals.iter().rev().find(|d| d.finding == id);
    for f in &mut sec {
        if let Some(d) = dismissed(&f.id) {
            f.status = SecStatus::Dismissed {
                by: d.by.clone(),
                reason: d.reason.clone(),
            };
        }
    }
    let mut review_dismissed: BTreeMap<String, String> = BTreeMap::new();
    for t in &mut tiers {
        if let Some(d) = dismissed(&t.id) {
            t.blocking = false;
            review_dismissed.insert(
                t.id.clone(),
                format!("dismissed by {}: {}", esc(&d.by), esc(&d.reason)),
            );
        }
    }
    // A proof that passes on the current head means the defect was fixed
    // after the review; it no longer blocks.
    for t in &mut tiers {
        if let Some(r) = input.replays.iter().rev().find(|r| r.finding == t.id) {
            if !r.still_failing && t.tier == Tier::Proven {
                t.blocking = false;
                review_dismissed.insert(
                    t.id.clone(),
                    format!(
                        "fixed, the proof now passes on `{}`",
                        &r.head_sha[..r.head_sha.len().min(10)]
                    ),
                );
            }
        }
    }
    let (packages, bad_packages) = parse_counted::<PackageFinding>(&security["packages"]);
    // A finding the report cannot read must not vanish from it: fail closed.
    let unreadable = [
        ("test-integrity", bad_cheats),
        ("review", bad_tiers),
        ("security", bad_sec),
        ("package", bad_packages),
    ];

    // Hidden-test state after the last fix wins over the code step's.
    let failing: Vec<(String, usize)> = match review["hidden_after_fix"]["failing"].as_array() {
        Some(_) => serde_json::from_value(review["hidden_after_fix"]["failing"].clone())
            .unwrap_or_default(),
        None => serde_json::from_value(code_out["not_delivered"].clone()).unwrap_or_default(),
    };
    let unverified: Vec<(String, usize)> = input
        .steps
        .get(&StepKind::HiddenTests)
        .and_then(|h| serde_json::from_value(h["unverified"].clone()).ok())
        .unwrap_or_default();

    let mut blocking = Vec::new();
    for (what, n) in unreadable.iter().filter(|(_, n)| *n > 0) {
        blocking.push(format!(
            "{n} {what} finding(s) could not be read; see the event log"
        ));
    }
    for r in input
        .rules
        .iter()
        .filter(|r| r.state == crate::policy_rules::RuleState::Failed)
    {
        blocking.push(format!("policy rule \"{}\" fails: {}", r.rule, r.detail));
    }
    let slow: Vec<&Value> = test["performance"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|p| p["regression"] == Value::Bool(true))
        .collect();
    if !slow.is_empty() && test["performance_blocks"] == Value::Bool(true) {
        blocking.push(format!("{} function(s) measurably slower", slow.len()));
    }
    let api_breaks: Vec<&Value> = test["api_breaks"]
        .as_array()
        .into_iter()
        .flatten()
        .collect();
    if !api_breaks.is_empty() && test["breaking_requested"] != Value::Bool(true) {
        blocking.push(format!(
            "{} breaking API change(s) the spec did not ask for",
            api_breaks.len()
        ));
    }
    let failed_migrations: Vec<&Value> = test["migrations"]["proofs"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|p| {
            matches!(
                p["outcome"].as_str(),
                Some("up_fails" | "down_fails" | "data_lost" | "schema_not_restored")
            )
        })
        .collect();
    if !failed_migrations.is_empty() {
        blocking.push(format!(
            "{} migration(s) failed on a real database",
            failed_migrations.len()
        ));
    }
    let changed_behaviour: Vec<&Value> = test["equivalence"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|f| f["outcome"] == "changed")
        .collect();
    if !changed_behaviour.is_empty() {
        blocking.push(format!(
            "behaviour changed in {} function(s) of a change that promised none",
            changed_behaviour.len()
        ));
    }
    if !failing.is_empty() {
        let mut reqs: Vec<&str> = failing.iter().map(|(r, _)| r.as_str()).collect();
        reqs.dedup();
        blocking.push(format!(
            "hidden acceptance tests fail for {}",
            reqs.join(", ")
        ));
    }
    if test["passed"] == Value::Bool(false) {
        blocking.push("the repository's own tests, lint or type checks fail".into());
    }
    let high_cheats = cheats
        .iter()
        .filter(|c| c.severity == CheatSeverity::High)
        .count();
    if high_cheats > 0 {
        blocking.push(format!(
            "{high_cheats} high-severity test-integrity finding(s)"
        ));
    }
    for b in security["gate"]["blocking"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|b| dismissed(b.as_str().unwrap_or("")).is_none())
    {
        blocking.push(format!("security: {}", esc(b.as_str().unwrap_or(""))));
    }
    let proven = tiers.iter().filter(|t| t.blocking).count();
    if proven > 0 {
        blocking.push(format!("{proven} proven review finding(s)"));
    }
    for (kind, label) in [(StepKind::Code, "coding"), (StepKind::Review, "review")] {
        if !input.steps.contains_key(&kind) {
            blocking.push(format!("the {label} step has not completed"));
        }
    }

    let mut md = String::new();
    let mut inline = Vec::new();
    md.push_str(MARKER);
    md.push('\n');
    let review_only = code_out["review_only"].as_bool() == Some(true);
    if review_only {
        md.push_str("> **Review mode.** AttestMR checked a change it did not write, against the merge request's title and description. Hidden acceptance tests were not run, and no code was changed.\n\n");
    }
    if blocking.is_empty() && review_only {
        md.push_str("## ✅ NO PROVEN DEFECTS\n\nNothing blocks. The leads and questions below are for the human reviewer; AttestMR never merges.\n\n");
    } else if blocking.is_empty() {
        md.push_str("## ✅ READY FOR HUMAN REVIEW\n\nNo blocking items. AttestMR never merges; a human decides.\n\n");
    } else {
        md.push_str("## ⛔ BLOCKED\n\n");
        for b in &blocking {
            let _ = writeln!(md, "- {b}");
        }
        md.push('\n');
    }

    // Test-integrity findings come first: they question every other result.
    if !cheats.is_empty() {
        md.push_str(
            "### Test integrity\n\n| Severity | Kind | Location | Evidence |\n|---|---|---|---|\n",
        );
        let mut sorted = cheats.clone();
        sorted.sort_by(|a, b| {
            b.severity
                .cmp(&a.severity)
                .then(a.file.cmp(&b.file))
                .then(a.lines.cmp(&b.lines))
        });
        for c in &sorted {
            let _ = writeln!(
                md,
                "| {} | {} | {}:{}-{} | {} |",
                serde_json::to_value(c.severity)
                    .ok()
                    .and_then(|v| v.as_str().map(String::from))
                    .unwrap_or_default(),
                serde_json::to_value(c.kind)
                    .ok()
                    .and_then(|v| v.as_str().map(String::from))
                    .unwrap_or_default(),
                esc(&c.file),
                c.lines.0,
                c.lines.1,
                esc(&c.evidence.chars().take(200).collect::<String>())
            );
        }
        md.push('\n');
    }

    if test["tests"] == "related" {
        md.push_str("> Visible tests: only those that name the changed code (`[policy.quality] test_scope = \"related\"`).\n\n");
    }
    md.push_str("### Requirements\n\n| Requirement | Hidden tests | Visible tests | Changed-line coverage |\n|---|---|---|---|\n");
    let visible = match test["passed"].as_bool() {
        Some(true) => "pass",
        Some(false) => "fail",
        None => "not run",
    };
    let coverage = test["changed_line_coverage"]["ratio"]
        .as_f64()
        .map(pct)
        .unwrap_or_else(|| "n/a".into());
    let hidden_ran = code_out["hidden_tests"]
        .as_str()
        .is_some_and(|s| s != "none");
    for r in &input.spec.requirements {
        let f: Vec<usize> = failing
            .iter()
            .filter(|(id, _)| *id == r.id)
            .map(|(_, c)| *c)
            .collect();
        let u: Vec<usize> = unverified
            .iter()
            .filter(|(id, _)| *id == r.id)
            .map(|(_, c)| *c)
            .collect();
        let hidden = if !hidden_ran {
            "not run".to_owned()
        } else if !f.is_empty() {
            format!("❌ fail (criteria {})", join(&f))
        } else if !u.is_empty() {
            format!("⚠️ pass; unverified criteria {}", join(&u))
        } else {
            "✅ pass".to_owned()
        };
        let _ = writeln!(
            md,
            "| {} {} | {hidden} | {visible} | {coverage} |",
            r.id,
            esc(&r.title_en)
        );
    }
    md.push('\n');

    if let Some(s) = input.summary {
        md.push_str("### What changes for users\n\n");
        if s.changes.is_empty() {
            md.push_str("Nothing user-visible.\n");
        }
        for c in &s.changes {
            let _ = writeln!(md, "- {} ({})", esc(&c.text_en), c.requirements.join(", "));
            if let Some(bn) = &c.text_bn {
                let _ = writeln!(md, "  - {}", esc(bn));
            }
        }
        md.push_str("\n### Not requested\n\n");
        if s.not_requested.is_empty() {
            md.push_str("Nothing found beyond the spec.\n");
        }
        for u in &s.not_requested {
            let _ = writeln!(
                md,
                "- {} — {} — {}",
                esc(&u.text_en),
                code(&format!("{}:{}", u.file, u.line)),
                esc(&u.concern)
            );
            if let Some(bn) = &u.text_bn {
                let _ = writeln!(md, "  - {}", esc(bn));
            }
        }
        md.push_str("\n### Not delivered\n\n");
        if s.not_delivered.is_empty() {
            md.push_str("Every requirement has passing hidden tests.\n");
        }
        for d in &s.not_delivered {
            let _ = writeln!(
                md,
                "- {} {}: {} (criteria {})",
                d.requirement,
                esc(&d.title),
                d.reason,
                join(&d.criteria)
            );
        }
        md.push('\n');
    }

    if !slow.is_empty() {
        md.push_str("### Performance\n\nTimed on the old and the new code with the same inputs, alternating runs in one sandbox.\n\n");
        for p in &slow {
            let _ = writeln!(
                md,
                "- {}: {:.0}% slower (median {:.3} ms to {:.3} ms per pass, p = {:.4})",
                code(&format!(
                    "{}::{}",
                    p["file"].as_str().unwrap_or(""),
                    p["function"].as_str().unwrap_or("")
                )),
                p["change"].as_f64().unwrap_or(0.0) * 100.0,
                p["base_ms"].as_f64().unwrap_or(0.0),
                p["head_ms"].as_f64().unwrap_or(0.0),
                p["p_value"].as_f64().unwrap_or(1.0)
            );
        }
        md.push('\n');
    }
    if let Some(n) = review["reused_findings"].as_u64().filter(|n| *n > 0) {
        let _ = writeln!(
            md,
            "> {n} review finding(s) carried over from the last review of this branch: their files did not change since.\n"
        );
    }
    let pii: Vec<&Value> = review["personal_data_flows"]
        .as_array()
        .into_iter()
        .flatten()
        .collect();
    if !pii.is_empty() {
        md.push_str("### Personal data\n\nPersonal data reaches these sinks on new lines. The reviewers were asked to prove a leak; a proven one is listed with the review findings.\n\n");
        for f in pii {
            let _ = writeln!(
                md,
                "- {} {} data `{}` into a {} call",
                code(&format!(
                    "{}:{}",
                    f["file"].as_str().unwrap_or(""),
                    f["line"]
                )),
                esc(f["category"].as_str().unwrap_or("")),
                f["field"].as_str().unwrap_or("").replace('`', "'"),
                f["sink"].as_str().unwrap_or("").replace('_', " ")
            );
        }
        md.push('\n');
    }
    if let Some(skipped) = review["not_reviewed"].as_object().filter(|m| !m.is_empty()) {
        let names: Vec<String> = skipped.keys().take(8).map(|k| code(k)).collect();
        let _ = writeln!(
            md,
            "> {} file(s) were built, tested and scanned but not given to the reviewers (lock files, vendored or generated code): {}{}\n",
            skipped.len(),
            names.join(", "),
            if skipped.len() > 8 { ", ..." } else { "" }
        );
    }
    let spots = input
        .steps
        .get(&StepKind::Risk)
        .map(|r| r["blind_spots"].clone())
        .unwrap_or_default();
    business_rules(&mut md, input, &spots);
    impact(&mut md, input);
    leads(&mut md, &spots);
    let applied: Vec<&crate::policy_rules::RuleOutcome> = input
        .rules
        .iter()
        .filter(|r| r.state != crate::policy_rules::RuleState::NotApplicable)
        .collect();
    if !applied.is_empty() {
        md.push_str("### Team policy\n\n");
        for r in applied {
            let mark = match r.state {
                crate::policy_rules::RuleState::Passed => "passes",
                crate::policy_rules::RuleState::Pending => "pending",
                _ => "**fails**",
            };
            let detail = if r.detail.is_empty() {
                String::new()
            } else {
                format!(": {}", esc(&r.detail))
            };
            let _ = writeln!(md, "- {} {mark}{detail}", esc(&r.rule));
        }
        md.push('\n');
    }
    let flaky: Vec<&str> = test["commands"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|c| c["flaky"] == Value::Bool(true))
        .filter_map(|c| c["command"].as_str())
        .collect();
    let flaky_tests: Vec<&str> = test["commands"]
        .as_array()
        .into_iter()
        .flatten()
        .flat_map(|c| c["flaky_tests"].as_array().into_iter().flatten())
        .filter_map(Value::as_str)
        .collect();
    if !flaky_tests.is_empty() {
        let _ = writeln!(
            md,
            "> **Flaky tests.** {} failed in some runs and passed in others with nothing changed. They do not block this merge request; fix or quarantine them.\n",
            flaky_tests.iter().take(20).map(|c| code(c)).collect::<Vec<_>>().join(", ")
        );
    } else if !flaky.is_empty() {
        let _ = writeln!(
            md,
            "> **Flaky tests.** {} failed and then passed on a rerun with nothing changed. They do not block this merge request; fix or quarantine them.\n",
            flaky.iter().map(|c| code(c)).collect::<Vec<_>>().join(", ")
        );
    }
    if !api_breaks.is_empty() {
        md.push_str("### Breaking API changes\n\nExisting callers break on these. ");
        md.push_str(if test["breaking_requested"] == Value::Bool(true) {
            "The spec asks for a breaking change, so they do not block.\n\n"
        } else {
            "The spec does not ask for a breaking change.\n\n"
        });
        let proofs: Vec<&Value> = test["api_proofs"]
            .as_array()
            .into_iter()
            .flatten()
            .collect();
        for b in &api_breaks {
            let _ = writeln!(
                md,
                "- {}: {}",
                code(b["file"].as_str().unwrap_or("")),
                esc(b["what"].as_str().unwrap_or(""))
            );
            if let Some(p) = proofs.iter().find(|p| p["what"] == b["what"]) {
                let mark = if p["proven"] == Value::Bool(true) {
                    "Shown"
                } else {
                    "Not shown"
                };
                let _ = writeln!(
                    md,
                    "  - {mark} with an old client's call {}: {}",
                    code(p["request"].as_str().unwrap_or("")),
                    esc(p["note"].as_str().unwrap_or(""))
                );
            }
        }
        md.push('\n');
    }
    let mig_findings = test["migrations"]["findings"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    let mig_proofs = test["migrations"]["proofs"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    let mig_skipped = test["migrations"]["skipped"].as_str();
    let db = test["migrations"]["database"]
        .as_str()
        .unwrap_or("the database");
    if !mig_findings.is_empty() || !mig_proofs.is_empty() || mig_skipped.is_some() {
        md.push_str("### Database migrations\n\n");
        if let Some(why) = mig_skipped {
            let _ = writeln!(md, "- Not run on a database: {}", esc(why));
        }
        for p in &mig_proofs {
            let file = code(p["file"].as_str().unwrap_or(""));
            let line = match p["outcome"].as_str() {
                Some("round_trips") => format!("- {file}: ran up and down on {db} with rows in every table; schema and data came back"),
                Some("up_only") => format!("- {file}: ran on {db} with rows in every table; no down script to test"),
                Some("up_fails") => format!("- **{file}: fails on a database with rows:** {}", code(p["error"].as_str().unwrap_or(""))),
                Some("down_fails") => format!("- **{file}: its down script fails:** {}", code(p["error"].as_str().unwrap_or(""))),
                Some("data_lost") => format!(
                    "- **{file}: up then down loses data** in {}",
                    p["tables"].as_array().into_iter().flatten().filter_map(Value::as_str).map(code).collect::<Vec<_>>().join(", ")
                ),
                Some("schema_not_restored") => format!("- **{file}: the down script does not restore the schema**"),
                _ => format!("- {file}: not run ({})", esc(p["reason"].as_str().unwrap_or(""))),
            };
            let _ = writeln!(md, "{line}");
        }
        for f in &mig_findings {
            let _ = writeln!(
                md,
                "- {} {}: {}",
                code(&format!(
                    "{}:{}",
                    f["file"].as_str().unwrap_or(""),
                    f["line"]
                )),
                f["kind"].as_str().unwrap_or(""),
                esc(f["evidence"].as_str().unwrap_or(""))
            );
        }
        md.push('\n');
    }

    if let Some(results) = test["equivalence"].as_array().filter(|r| !r.is_empty()) {
        md.push_str("### Behaviour kept?\n\nThe spec says this change keeps behaviour. Changed functions were called with generated inputs on the old and the new code.\n\n");
        for f in results {
            let name = code(&format!(
                "{}::{}",
                f["file"].as_str().unwrap_or(""),
                f["function"].as_str().unwrap_or("")
            ));
            let line = match f["outcome"].as_str() {
                Some("same") => format!("- {name}: same results for {} inputs", f["inputs"]),
                Some("changed") => format!(
                    "- **{name}: behaviour changed.** Input {}: before {}, after {}",
                    code(&f["input"].to_string()),
                    code(&f["before"].to_string()),
                    code(&f["after"].to_string())
                ),
                Some("nondeterministic") => format!("- {name}: results differ between two calls on the old code, so it was not compared"),
                _ => format!("- {name}: not compared ({})", esc(f["reason"].as_str().unwrap_or(""))),
            };
            let _ = writeln!(md, "{line}");
        }
        md.push('\n');
    }

    let by_tier = |t: Tier| tiers.iter().filter(move |f| f.tier == t);
    if by_tier(Tier::Proven).next().is_some() {
        md.push_str(
            "### Proven review findings\n\nEach has a proof that fails on this branch.\n\n",
        );
        for f in by_tier(Tier::Proven) {
            let lead = &f.members[0].finding;
            let _ = writeln!(
                md,
                "- **{}** {} {}{}",
                f.id,
                code(&format!(
                    "{}:{}",
                    lead.location.file, lead.location.start_line
                )),
                esc(&lead.claim),
                if f.regression { " (regression)" } else { "" }
            );
            let _ = writeln!(md, "  Expected: {}", esc(&lead.expected_behaviour));
            if let Some(note) = review_dismissed.get(&f.id) {
                let _ = writeln!(md, "  Not blocking: {note}");
            }
            if let Some(p) = &f.proof {
                md.push_str(&details("Proof", &proof_markdown(p)));
            }
            if review_dismissed.contains_key(&f.id) {
                continue;
            }
            inline.push(InlineItem {
                id: f.id.clone(),
                tier: "PROVEN".into(),
                claim: lead.claim.clone(),
                path: lead.location.file.clone(),
                line: lead.location.start_line,
                body: format!(
                    "**Proven ({}):** {}\n\nExpected: {}\n\n{}{}",
                    f.id,
                    esc(&lead.claim),
                    esc(&lead.expected_behaviour),
                    f.proof
                        .as_ref()
                        .map(|p| details("Proof", &proof_markdown(p)))
                        .unwrap_or_default(),
                    dismiss_hint(&f.id)
                ),
            });
        }
        md.push('\n');
    }
    // Learned muting applies only to unproven tiers; PROVEN never reaches this check.
    let muted = |f: &TieredFinding| {
        input.policy.as_ref().is_some_and(|p| {
            p.mutes(
                "AGREED",
                &serde_json::to_value(f.category)
                    .ok()
                    .and_then(|v| v.as_str().map(String::from))
                    .unwrap_or_default(),
            )
        })
    };
    let muted_agreed: Vec<&TieredFinding> = by_tier(Tier::Agreed).filter(|f| muted(f)).collect();
    if by_tier(Tier::Agreed).any(|f| !muted(f)) {
        md.push_str("### Questions both reviewers raised\n\nNo proof; not blocking.\n\n");
        for f in by_tier(Tier::Agreed).filter(|f| !muted(f)) {
            let lead = &f.members[0].finding;
            let _ = writeln!(
                md,
                "- **{}** {} {}",
                f.id,
                code(&format!(
                    "{}:{}",
                    lead.location.file, lead.location.start_line
                )),
                esc(&lead.claim)
            );
            if review_dismissed.contains_key(&f.id) {
                continue;
            }
            inline.push(InlineItem {
                id: f.id.clone(),
                tier: "AGREED".into(),
                claim: lead.claim.clone(),
                path: lead.location.file.clone(),
                line: lead.location.start_line,
                body: format!(
                    "**Question ({}):** {}{}",
                    f.id,
                    esc(&lead.claim),
                    dismiss_hint(&f.id)
                ),
            });
        }
        md.push('\n');
    }
    if !muted_agreed.is_empty() {
        let mut body = String::new();
        for f in &muted_agreed {
            let lead = &f.members[0].finding;
            let _ = writeln!(
                body,
                "- **{}** {} {}",
                f.id,
                code(&format!(
                    "{}:{}",
                    lead.location.file, lead.location.start_line
                )),
                esc(&lead.claim)
            );
        }
        md.push_str(&details(
            &format!("{} question(s) muted by learned policy", muted_agreed.len()),
            &body,
        ));
        md.push('\n');
    }
    if by_tier(Tier::Disputed).next().is_some() {
        md.push_str("### Reviewers disagree\n\n");
        for f in by_tier(Tier::Disputed) {
            let lead = &f.members[0].finding;
            let _ = writeln!(
                md,
                "- **{}** {} {}\n  Counter-argument: {}",
                f.id,
                code(&format!(
                    "{}:{}",
                    lead.location.file, lead.location.start_line
                )),
                esc(&lead.claim),
                esc(f.dispute.as_deref().unwrap_or("none given"))
            );
        }
        md.push('\n');
    }

    let (open, dismissed): (Vec<&SecFinding>, Vec<&SecFinding>) = sec
        .iter()
        .partition(|f| !matches!(f.status, SecStatus::Dismissed { .. }));
    if !open.is_empty() || !packages.is_empty() || !dismissed.is_empty() {
        md.push_str("### Security and dependencies\n\n");
        if !open.is_empty() {
            md.push_str("| Id | Severity | Tool | Location | Message |\n|---|---|---|---|---|\n");
            for f in &open {
                let _ = writeln!(
                    md,
                    "| {} | {} | {} | {}:{} | {} |",
                    esc(&f.id),
                    serde_json::to_value(f.severity)
                        .ok()
                        .and_then(|v| v.as_str().map(String::from))
                        .unwrap_or_default(),
                    esc(&f.tool),
                    esc(&f.file),
                    f.line.unwrap_or(0),
                    esc(&f.message.chars().take(200).collect::<String>())
                );
            }
            md.push('\n');
        }
        for p in &packages {
            let _ = writeln!(
                md,
                "- {} {} ({}): {}",
                if p.blocking { "⛔" } else { "⚠️" },
                code(&p.dependency.name),
                esc(&p.dependency.file),
                esc(&p.message)
            );
        }
        if !dismissed.is_empty() {
            let mut body = String::new();
            for f in &dismissed {
                if let SecStatus::Dismissed { by, reason } = &f.status {
                    let _ = writeln!(body, "- {} by {}: {}", esc(&f.id), esc(by), esc(reason));
                }
            }
            md.push_str(&details(
                &format!("{} dismissed finding(s)", dismissed.len()),
                &body,
            ));
        }
        if let Some(tools) = security["tools"].as_object() {
            let list: Vec<String> = tools
                .iter()
                .map(|(k, v)| format!("{} {}", esc(k), esc(v.as_str().unwrap_or("?"))))
                .collect();
            let _ = writeln!(md, "\n<sub>Scanners: {}</sub>", list.join(", "));
        }
        md.push('\n');
    }

    // The step may have only checked business rules, which have their own section.
    if !mutation["visible"].is_null() || !mutation["hidden"].is_null() {
        md.push_str("### Mutation testing\n\n");
        for which in ["visible", "hidden"] {
            let m = &mutation[which];
            if let Some(score) = m["score"].as_f64() {
                let _ = writeln!(
                    md,
                    "- {which} tests catch {} of {} mutant(s) on changed lines",
                    pct(score),
                    m["mutants"].as_u64().unwrap_or(0)
                );
            }
        }
        if mutation["sampled"] == Value::Bool(true) {
            md.push_str("- Mutants were sampled to fit the time budget.\n");
        }
        let surviving: Vec<String> = mutation["visible"]["surviving"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|s| {
                format!(
                    "- {} {}",
                    code(&format!(
                        "{}:{}",
                        s["file"].as_str().unwrap_or(""),
                        s["line"]
                    )),
                    esc(s["mutation"].as_str().unwrap_or(""))
                )
            })
            .collect();
        if !surviving.is_empty() {
            md.push_str(&details(
                &format!(
                    "{} surviving mutant(s): the tests do not catch these",
                    surviving.len()
                ),
                &surviving.join("\n"),
            ));
        }
        md.push('\n');
    }

    if let Some(score) = risk["score"].as_u64() {
        let _ = writeln!(
            md,
            "### Risk {score} / 100 (route: {})\n",
            esc(risk["route"].as_str().unwrap_or("?"))
        );
        let factors: Vec<Factor> = parse(&risk["factors"]);
        md.push_str("| Factor | Points | Detail |\n|---|---|---|\n");
        for f in &factors {
            let _ = writeln!(
                md,
                "| {} | {} / {} | {} |",
                esc(&f.name),
                f.points,
                f.max,
                esc(&f.detail)
            );
        }
        let approvers: Vec<String> = parse(&risk["required_approvers"]);
        if !approvers.is_empty() {
            // Shown as code so the description itself does not notify them twice.
            let list: Vec<String> = approvers.iter().map(|a| code(a)).collect();
            let _ = writeln!(md, "\nRequired approvers: {}", list.join(", "));
        }
        md.push('\n');
    }

    let incidents: Vec<HistoryNote> = parse(&review["related_incidents"]);
    if !incidents.is_empty() {
        md.push_str("### Related incidents\n\n");
        for n in &incidents {
            let link = n
                .url
                .as_deref()
                .filter(|u| u.starts_with("https://"))
                .map(|u| format!(" ({})", u.replace(['(', ')', ' '], "")))
                .unwrap_or_default();
            let _ = writeln!(
                md,
                "- {}: {}{link} — matched {}",
                esc(&n.id),
                esc(&n.title),
                code(&n.matched)
            );
        }
        md.push('\n');
    }

    if input.air_gapped && !input.usage.is_empty() {
        let mut models: Vec<String> = input
            .usage
            .iter()
            .map(|u| format!("{} ({})", code(&u.model), esc(&u.role)))
            .collect();
        models.sort();
        models.dedup();
        let _ = writeln!(
            md,
            "> **Self-hosted models.** This review ran air-gapped on {}. Smaller local models catch fewer defects than the largest hosted ones, so a report with no findings is weaker evidence here; the proofs, hidden tests and scanners are unaffected.\n",
            models.join(", ")
        );
    }

    if !input.usage.is_empty() {
        // Input counts what the model read, cached or not: with prompt
        // caching nearly all of a prompt can be cache reads and writes.
        let mut per: BTreeMap<(String, String), (Usd, u64, u64, u64)> = BTreeMap::new();
        let mut total = Usd::ZERO;
        for u in &input.usage {
            let e = per
                .entry((u.role.clone(), u.model.clone()))
                .or_insert((Usd::ZERO, 0, 0, 0));
            let cached = u.cache_read_tokens + u.cache_write_tokens;
            e.0 += u.cost;
            e.1 += u.input_tokens + cached;
            e.2 += cached;
            e.3 += u.output_tokens;
            total += u.cost;
        }
        let mut body = String::from(
            "| Role | Model | Input tokens | Of which cached | Output tokens | Cost |\n|---|---|---|---|---|---|\n",
        );
        for ((role, model), (cost, i, c, o)) in &per {
            let _ = writeln!(
                body,
                "| {} | {} | {i} | {c} | {o} | {cost} |",
                esc(role),
                esc(model)
            );
        }
        md.push_str(&details(&format!("Cost {total}"), &body));
        md.push('\n');
    }

    let _ = write!(md, "<sub>Run {}", code(&input.run_id));
    if let Some(url) = input
        .events_url
        .as_deref()
        .filter(|u| u.starts_with("https://") || u.starts_with("http://"))
    {
        let _ = write!(md, " · [event log]({})", url.replace(['(', ')', ' '], ""));
    }
    md.push_str(" · AttestMR never merges.</sub>\n");
    if let Some(p) = input.policy.as_ref().filter(|p| !p.reasons.is_empty()) {
        let _ = writeln!(
            md,
            "<sub>Learned policy: {}.</sub>",
            p.reasons
                .iter()
                .map(|r| esc(r))
                .collect::<Vec<_>>()
                .join("; ")
        );
    }

    Report {
        markdown: md,
        blocking,
        inline,
    }
}

/// The static leads, under "Often missed in review".
fn leads(md: &mut String, spots: &Value) {
    let list = |k: &str| spots[k].as_array().cloned().unwrap_or_default();
    let (loops, broken, dupes, unbounded, sec_leads) = (
        list("query_loops"),
        list("broken_callers"),
        list("duplicates"),
        list("unbounded_queries"),
        list("security"),
    );
    let safety = list("safety");
    if !loops.is_empty()
        || !broken.is_empty()
        || !dupes.is_empty()
        || !unbounded.is_empty()
        || !sec_leads.is_empty()
        || !safety.is_empty()
    {
        md.push_str("### Often missed in review

Found by a static scan of the changed lines, without a model. Each was handed to the reviewers to prove; only a proven one blocks.

");
        // A file full of them (a batch job) gets three and a count.
        let mut per_file: BTreeMap<String, usize> = BTreeMap::new();
        for l in &loops {
            let file = l["file"].as_str().unwrap_or("").to_owned();
            let seen = per_file.entry(file).or_default();
            *seen += 1;
            if *seen > 3 {
                continue;
            }
            let what = match l["kind"].as_str() {
                Some("remote") => "a remote call per loop iteration",
                Some("lazy_load") => "a related record loaded per row (N+1)",
                Some("eager_per_row") => {
                    "a list query that loads each row's EAGER association with its own query (N+1)"
                }
                _ => "a database query per loop iteration (N+1)",
            };
            let _ = writeln!(
                md,
                "- {} {what}, in the loop at line {}: {}",
                code(&format!(
                    "{}:{}",
                    l["file"].as_str().unwrap_or(""),
                    l["line"]
                )),
                l["loop_line"],
                code(l["evidence"].as_str().unwrap_or(""))
            );
        }
        for (file, n) in per_file.iter().filter(|(_, n)| **n > 3) {
            let _ = writeln!(md, "- {} more in {}", n - 3, code(file));
        }
        for l in &sec_leads {
            let what = match l["kind"].as_str() {
                Some("sql_from_value") => "SQL built from a value instead of a parameter",
                _ => "a file path from the caller with no check that it stays in its folder",
            };
            let _ = writeln!(
                md,
                "- {} {what}: {}",
                code(&format!(
                    "{}:{}",
                    l["file"].as_str().unwrap_or(""),
                    l["line"]
                )),
                code(l["evidence"].as_str().unwrap_or(""))
            );
        }
        for l in &safety {
            let what = match l["kind"].as_str() {
                Some("null_guard_removed") => "a check for a missing value was removed",
                Some("maybe_missing") => "a lookup that may find nothing is used without a check",
                Some("actor_unused") => "a new function takes the acting user and never checks it",
                _ => "a new route handler lacks the authentication its neighbours require",
            };
            let _ = writeln!(
                md,
                "- {} {what}: {}",
                code(&format!(
                    "{}:{}",
                    l["file"].as_str().unwrap_or(""),
                    l["line"]
                )),
                code(l["evidence"].as_str().unwrap_or(""))
            );
        }
        for u in &unbounded {
            let _ = writeln!(
                md,
                "- {} loads every row (no filter, limit or page): {}",
                code(&format!(
                    "{}:{}",
                    u["file"].as_str().unwrap_or(""),
                    u["line"]
                )),
                code(u["evidence"].as_str().unwrap_or(""))
            );
        }
        for b in &broken {
            let at: Vec<String> = b["called_at"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .map(code)
                .collect();
            let _ = match b["signature"].as_str() {
                Some(sig) => writeln!(
                    md,
                    "- {} in {} {sig}, but is called with fewer at {}",
                    code(b["symbol"].as_str().unwrap_or("")),
                    code(b["removed_from"].as_str().unwrap_or("")),
                    at.join(", ")
                ),
                None => writeln!(
                    md,
                    "- {} was removed from {} but is still called at {}",
                    code(b["symbol"].as_str().unwrap_or("")),
                    code(b["removed_from"].as_str().unwrap_or("")),
                    at.join(", ")
                ),
            };
        }
        for d in &dupes {
            let _ = writeln!(
                md,
                "- new {} at {} looks like the existing helper at {}",
                code(d["name"].as_str().unwrap_or("")),
                code(d["added_at"].as_str().unwrap_or("")),
                code(d["existing"].as_str().unwrap_or(""))
            );
        }
        md.push('\n');
    }
}

/// Who depends on the changed functions, and which no test reaches.
fn impact(md: &mut String, input: &ReportInput) {
    let Some(map) = input.steps.get(&StepKind::Risk).and_then(|r| {
        serde_json::from_value::<attestmr_analysis::codemap::CodeMap>(r["impact"].clone()).ok()
    }) else {
        return;
    };
    impact_map(md, &map);
}

fn impact_map(md: &mut String, map: &attestmr_analysis::codemap::CodeMap) {
    let lines = attestmr_analysis::codemap::summary_lines(map);
    if lines.is_empty() {
        return;
    }
    let untested = map.untested().len();
    md.push_str("### Who depends on the changed code\n\n");
    if untested > 0 {
        let _ = writeln!(
            md,
            "**{untested} changed function(s) no test reaches**, directly or through their callers.\n"
        );
    }
    for l in lines.iter().take(12) {
        let _ = writeln!(md, "- {}", esc(l));
    }
    if lines.len() > 12 {
        let _ = writeln!(md, "- {} more", lines.len() - 12);
    }
    md.push('\n');
}

/// Rules a change alters in existing code, with whether a test notices the
/// old rule. Tests can all pass while one of these changes what users get.
fn business_rules(md: &mut String, input: &ReportInput, spots: &Value) {
    let checked = input
        .steps
        .get(&StepKind::Mutation)
        .map(|m| m["rules"].clone())
        .filter(|r| r["changes"].is_array());
    rule_list(md, checked, spots);
}

fn rule_list(md: &mut String, checked_by_tests: Option<Value>, spots: &Value) {
    let changes = checked_by_tests
        .as_ref()
        .map(|r| r["changes"].clone())
        .unwrap_or_else(|| spots["rule_changes"].clone());
    let Some(changes) = changes.as_array().filter(|c| !c.is_empty()) else {
        return;
    };
    // An effect that moved into a new helper is expected to pass with the
    // old one put back: the write still happens, now in the helper.
    let unpinned = changes
        .iter()
        .filter(|c| c["pinned"] == false && c["moved_to"].is_null())
        .count();
    let checked = changes.iter().filter(|c| c["pinned"].is_boolean()).count();
    md.push_str("### Business rules this change alters\n\n");
    if let Some(r) = &checked_by_tests {
        let tests = if r["tests"] == "related" {
            "related"
        } else {
            "project's"
        };
        let verdict = if let Some(e) = r["error"].as_str() {
            format!("They could not be checked: {}.", esc(e))
        } else if checked == 0 {
            "None could be checked; the reason is given with each.".to_owned()
        } else if unpinned == 0 {
            format!("A test notices every one of the {checked} checked.")
        } else {
            format!(
                "**{unpinned} still pass{} every test with the old rule**: if the change was not meant, nothing would catch it. Confirm each against the requirements, or add a test.",
                if unpinned == 1 { "es" } else { "" }
            )
        };
        let _ = writeln!(
            md,
            "Each was put back to its old version alone and the {tests} tests run against it. {verdict}\n"
        );
    } else {
        md.push_str("Confirm each is intended.\n\n");
    }
    for c in changes.iter().take(16) {
        let kind = c["kind"].as_str().unwrap_or("").replace('_', " ");
        let before = c["before"].as_str().unwrap_or("");
        let after = c["after"].as_str().unwrap_or("");
        let moved = c["moved_to"].as_str();
        let what = match (after.is_empty(), moved) {
            (true, Some(helper)) => format!(
                "{} removed; the change adds {}, which does this write",
                code(before),
                code(&format!("{helper}()"))
            ),
            (true, None) => format!("{} removed", code(before)),
            _ => format!("{} → {}", code(before), code(after)),
        };
        let pin = match (c["pinned"].as_bool(), c["status"].as_str()) {
            (Some(false), _) if moved.is_some() => {
                " — no test tells the old write from the new one; check the new one covers every case"
            }
            (Some(true), _) => " — a test notices",
            (Some(false), _) => " — **no test notices**",
            (None, Some("timed_out")) => " — not checked: the tests timed out with the old rule",
            (None, Some("did_not_build")) => " — not checked: the old rule did not build here",
            (None, Some("cannot_put_back")) => " — not checked: it cannot be put back on its own",
            (None, Some("out_of_time")) => " — not checked: the time budget ran out",
            (None, Some("over_limit")) => " — not checked: over the 12 checked per run",
            _ => "",
        };
        let _ = writeln!(
            md,
            "- {} in {}, {kind}: {what}{pin}",
            code(&format!(
                "{}:{}",
                c["file"].as_str().unwrap_or(""),
                c["line"]
            )),
            code(c["function"].as_str().unwrap_or(""))
        );
    }
    if changes.len() > 16 {
        let _ = writeln!(md, "- {} more", changes.len() - 16);
    }
    md.push('\n');
}

fn join(v: &[usize]) -> String {
    v.iter()
        .map(|c| c.to_string())
        .collect::<Vec<_>>()
        .join(", ")
}

/// The review comment while the full review runs: what a static pass found
/// in seconds (test cheating, leads, changed business rules, who depends on
/// the change). The full report replaces it in place.
pub fn progress(
    cheating: &Value,
    spots: &Value,
    map: &attestmr_analysis::codemap::CodeMap,
) -> String {
    let mut md = String::new();
    md.push_str(MARKER);
    md.push_str("\n## ⏳ REVIEW IN PROGRESS\n\nThe build, tests, security scanners, mutation testing and the review are running; this comment is replaced with the full report when they finish. Found so far by a static pass, without running anything:\n\n");
    let findings = cheating.as_array().cloned().unwrap_or_default();
    if findings.is_empty() {
        md.push_str("- No test cheating found.\n\n");
    } else {
        md.push_str("### Test cheating\n\n");
        for f in &findings {
            let _ = writeln!(
                md,
                "- **{}** {} at {}: {}",
                f["severity"].as_str().unwrap_or("").to_uppercase(),
                f["kind"].as_str().unwrap_or("").replace('_', " "),
                code(&format!(
                    "{}:{}",
                    f["file"].as_str().unwrap_or(""),
                    f["lines"][0]
                )),
                esc(f["evidence"]
                    .as_str()
                    .unwrap_or("")
                    .lines()
                    .next()
                    .unwrap_or(""))
            );
        }
        md.push('\n');
    }
    leads(&mut md, spots);
    rule_list(&mut md, None, spots);
    impact_map(&mut md, map);
    md
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_effect_moved_into_a_new_helper_is_not_counted_as_unprotected() {
        let rules = serde_json::json!({"tests": "related", "changes": [
            {"file": "a.py", "line": 3, "function": "sync", "kind": "effect_removed",
             "before": "user.save()", "after": "", "pinned": false, "status": "not_pinned",
             "moved_to": "update_is_staff"},
            {"file": "a.py", "line": 9, "function": "sync", "kind": "effect_removed",
             "before": "audit(user)", "after": "", "pinned": false, "status": "not_pinned"}
        ]});
        let mut md = String::new();
        rule_list(&mut md, Some(rules), &serde_json::json!({}));
        assert!(md.contains("**1 still passes every test"), "{md}");
        assert!(md.contains("the change adds `update_is_staff()`"), "{md}");
        assert!(
            md.contains("no test tells the old write from the new one"),
            "{md}"
        );
        assert!(
            md.contains("`audit(user)` removed — **no test notices**"),
            "{md}"
        );
    }

    #[test]
    fn untrusted_text_cannot_ping_inject_html_or_pose_as_a_command() {
        let e = esc("/attestmr approve @alice <script>x</script> [a](http://x) | `c`");
        assert!(!e.contains("/attestmr"));
        assert!(!e.contains('@'));
        assert!(!e.contains('<'));
        assert!(!e.contains("]("));
        assert!(!e.contains('|'));
        assert!(!e.contains('`'));
        assert!(esc("ok\n/attestmr run").contains("&#47;attestmr run"));
    }

    #[test]
    fn fences_outgrow_their_content() {
        let f = fence("py", "a = '```'\n````");
        assert!(f.starts_with("`````py\n"));
        assert!(f.ends_with("\n`````"));
    }
}
