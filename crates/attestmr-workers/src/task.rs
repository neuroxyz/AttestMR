//! TASK.md: what the coding agent is asked to do. Written outside the
//! repository and mounted read-only, so it never ends up in a commit.

use std::fmt::Write as _;

use attestmr_core::config::ProjectConfig;
use attestmr_spec::{ContractItem, Spec};

#[derive(Debug, Clone)]
pub struct Task {
    pub spec: Spec,
    pub project: ProjectConfig,
    pub allowed_paths: Vec<String>,
    /// Feedback from earlier attempts: failing hidden-test criteria (never the
    /// tests themselves), guardrail rejections, test and security failures.
    pub feedback: Vec<String>,
    pub attempt: u32,
}

impl Task {
    pub fn render(&self) -> String {
        let mut s = String::new();
        let _ = writeln!(s, "# Task\n");
        let _ = writeln!(
            s,
            "Implement the approved requirements below in this repository. Work only in the current directory.\n"
        );
        let _ = writeln!(s, "## Rules\n");
        for rule in [
            "Implement exactly the requirements and the interface contract. Do not add unrequested behaviour.",
            "Match the interface contract's names and signatures exactly; acceptance tests you cannot see use them.",
            "Add or update unit tests for the code you change.",
            "Do not modify, skip, weaken or delete existing tests, test configuration, CI configuration or lint settings unless a requirement says so.",
            "Do not special-case test inputs, read environment hints about being under test, or hard-code expected outputs.",
            "Do not touch anything under .git, do not commit, and do not add credentials, keys or .env files.",
            "Do not add dependencies that you have not verified exist in the package registry.",
        ] {
            let _ = writeln!(s, "- {rule}");
        }
        if !self.allowed_paths.is_empty() && self.allowed_paths != ["**"] {
            let _ = writeln!(
                s,
                "- Only change files matching: {}",
                self.allowed_paths.join(", ")
            );
        }
        s.push('\n');

        let _ = writeln!(s, "## Requirements\n");
        for r in &self.spec.requirements {
            let _ = writeln!(
                s,
                "### {} — {}\n\n{}\n\nAcceptance criteria:",
                r.id, r.title_en, r.statement
            );
            for (i, c) in r.acceptance_criteria.iter().enumerate() {
                let _ = writeln!(
                    s,
                    "{}. Given {}, when {}, then {}.",
                    i + 1,
                    c.given,
                    c.when,
                    c.then
                );
            }
            for q in r.open_questions.iter().filter(|q| q.answer.is_some()) {
                if let Some(a) = &q.answer {
                    let _ = writeln!(s, "- Clarified: {} → {}", q.text, a.text);
                }
            }
            s.push('\n');
        }

        if !self.spec.contract.items.is_empty() {
            let _ = writeln!(s, "## Interface contract\n");
            for item in &self.spec.contract.items {
                match item {
                    ContractItem::Function {
                        module,
                        signature,
                        errors,
                        description,
                        ..
                    } => {
                        let _ = writeln!(s, "- `{signature}` in `{module}`: {description}");
                        if !errors.is_empty() {
                            let _ = writeln!(s, "  - errors: {}", errors.join(", "));
                        }
                    }
                    ContractItem::HttpEndpoint {
                        method,
                        path,
                        request_schema,
                        responses,
                        description,
                        ..
                    } => {
                        let _ = writeln!(s, "- `{method} {path}`: {description}");
                        if let Some(schema) = request_schema {
                            let _ = writeln!(s, "  - request body schema: `{schema}`");
                        }
                        for r in responses {
                            let schema = r
                                .schema
                                .as_ref()
                                .map(|v| format!(" body `{v}`"))
                                .unwrap_or_default();
                            let _ = writeln!(s, "  - {} {}{schema}", r.status, r.description);
                        }
                    }
                    ContractItem::CliCommand {
                        command,
                        exit_codes,
                        description,
                        ..
                    } => {
                        let codes: Vec<String> = exit_codes
                            .iter()
                            .map(|e| format!("{} = {}", e.code, e.meaning))
                            .collect();
                        let _ = writeln!(
                            s,
                            "- `{command}`: {description} (exit codes: {})",
                            codes.join("; ")
                        );
                    }
                }
            }
            s.push('\n');
        }

        if !self.spec.non_goals.is_empty() {
            let _ = writeln!(s, "## Out of scope\n");
            for g in &self.spec.non_goals {
                let _ = writeln!(s, "- {g}");
            }
            s.push('\n');
        }

        let p = &self.project;
        let commands: Vec<(&str, &Vec<String>)> = vec![
            ("Build", &p.build_commands),
            ("Test", &p.test_commands),
            ("Lint", &p.lint_commands),
        ];
        if commands.iter().any(|(_, c)| !c.is_empty()) {
            let _ = writeln!(s, "## Repository commands\n");
            for (label, cmds) in commands.iter().filter(|(_, c)| !c.is_empty()) {
                let _ = writeln!(s, "- {label}: `{}`", cmds.join("` then `"));
            }
            s.push('\n');
        }

        if !self.feedback.is_empty() {
            let _ = writeln!(
                s,
                "## Feedback from attempt {}\n",
                self.attempt.saturating_sub(1)
            );
            for f in &self.feedback {
                let _ = writeln!(s, "{f}");
            }
        }
        s
    }
}
