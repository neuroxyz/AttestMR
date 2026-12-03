//! A small mutation tester for languages without a dedicated tool (Go, Java,
//! Kotlin, PHP, C#, Swift, Dart, Ruby, C/C++): flip one operator on a changed
//! line, run the project's tests offline, and see whether they notice.
//!
//! It is deliberately simple: textual operators on code lines only, one
//! mutant per line and operator, a cap on the number of mutants, and a
//! mutant that does not compile counts as invalid rather than caught.

use std::collections::BTreeSet;

use attestmr_core::config::Language;

use crate::mutation::{Mutant, MutantStatus};

/// (find, replace, description). Spaced forms avoid generics (`List<String>`)
/// and arrows (`->`, `=>`).
const OPERATORS: &[(&str, &str, &str)] = &[
    (" == ", " != ", "`==` to `!=`"),
    (" != ", " == ", "`!=` to `==`"),
    (" <= ", " < ", "`<=` to `<`"),
    (" >= ", " > ", "`>=` to `>`"),
    (" < ", " <= ", "`<` to `<=`"),
    (" > ", " >= ", "`>` to `>=`"),
    (" && ", " || ", "`&&` to `||`"),
    (" || ", " && ", "`||` to `&&`"),
    (" + ", " - ", "`+` to `-`"),
    (" - ", " + ", "`-` to `+`"),
    (
        "return true",
        "return false",
        "`return true` to `return false`",
    ),
    (
        "return false",
        "return true",
        "`return false` to `return true`",
    ),
];

/// Most mutants per run; each is a full test run.
pub const MAX_MUTANTS: usize = 40;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Candidate {
    pub file: String,
    pub line: u32,
    pub description: String,
    /// The whole file with the mutation applied.
    pub mutated: String,
    /// Tests to run against this one instead of the run's own, when fewer
    /// tests are known to reach the changed code.
    pub tests: Option<String>,
}

fn is_code(line: &str) -> bool {
    let t = line.trim_start();
    !(t.is_empty()
        || t.starts_with("//")
        || t.starts_with('#')
        || t.starts_with("/*")
        || t.starts_with('*')
        || t.starts_with("import ")
        || t.starts_with("package ")
        || t.starts_with("use ")
        || t.starts_with("using "))
}

/// Mutants for the changed `lines` of one file.
pub fn candidates(file: &str, content: &str, lines: &BTreeSet<u32>) -> Vec<Candidate> {
    let all: Vec<&str> = content.split_inclusive('\n').collect();
    let mut out = Vec::new();
    for &n in lines {
        let Some(line) = all.get(n as usize - 1) else {
            continue;
        };
        if !is_code(line) {
            continue;
        }
        // Inside a string literal the operator is text, not code.
        let code_part = line
            .split(['"', '\''])
            .step_by(2)
            .collect::<Vec<_>>()
            .join("\u{0}");
        for (find, replace, what) in OPERATORS {
            if !code_part.contains(find) {
                continue;
            }
            let Some(at) = line.find(find) else { continue };
            let mut mutated_line = String::with_capacity(line.len());
            mutated_line.push_str(&line[..at]);
            mutated_line.push_str(replace);
            mutated_line.push_str(&line[at + find.len()..]);
            let mut mutated = String::with_capacity(content.len());
            for (i, l) in all.iter().enumerate() {
                mutated.push_str(if i + 1 == n as usize {
                    &mutated_line
                } else {
                    l
                });
            }
            out.push(Candidate {
                file: file.to_owned(),
                line: n,
                description: (*what).to_owned(),
                mutated,
                tests: None,
            });
        }
    }
    out
}

/// Output that means the mutant did not build, so the tests never judged it.
pub fn did_not_compile(language: Language, output: &str) -> bool {
    let markers: &[&str] = match language {
        Language::Go => &[
            "[build failed]",
            "# example",
            "cannot use",
            "invalid operation",
            "mismatched types",
        ],
        Language::Java | Language::Kotlin => &[
            "COMPILATION ERROR",
            "Compilation failed",
            "compileKotlin FAILED",
            "compileJava FAILED",
        ],
        Language::Csharp => &["error CS", "Build FAILED"],
        Language::Swift => &["error: compile command failed", ": error:"],
        Language::Dart => &["Compilation failed", "Error: "],
        Language::Cpp => &["error:", "Error 1"],
        Language::Php => &["PHP Parse error", "ParseError"],
        Language::Ruby => &["SyntaxError", "syntax error"],
        _ => &[],
    };
    markers.iter().any(|m| output.contains(m))
}

pub fn status(language: Language, passed: bool, timed_out: bool, output: &str) -> MutantStatus {
    if timed_out {
        MutantStatus::Timeout
    } else if passed {
        MutantStatus::Survived
    } else if did_not_compile(language, output) {
        MutantStatus::Invalid
    } else {
        MutantStatus::Killed
    }
}

pub fn mutant(c: &Candidate, status: MutantStatus) -> Mutant {
    Mutant {
        file: c.file.clone(),
        line: Some(c.line),
        description: c.description.clone(),
        status,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn operators_on_code_lines_only() {
        let src = "package cart\n\n// total == sum\nfunc Total(xs []int) int {\n\tif len(xs) == 0 {\n\t\treturn 0\n\t}\n\tlog(\"a == b\")\n\treturn xs[0] + Total(xs[1:])\n}\n";
        let lines: BTreeSet<u32> = [3, 5, 8, 9].into();
        let c = candidates("cart.go", src, &lines);
        let got: Vec<(u32, &str)> = c.iter().map(|c| (c.line, c.description.as_str())).collect();
        assert_eq!(
            got,
            vec![(5, "`==` to `!=`"), (9, "`+` to `-`")],
            "comments and strings are left alone"
        );
        assert!(c[0].mutated.contains("if len(xs) != 0 {"));
        assert_eq!(c[0].mutated.lines().count(), src.lines().count());
    }

    #[test]
    fn generics_are_not_comparisons() {
        let src = "List<String> names = new ArrayList<>();\nif (a < b) { x(); }\n";
        let c = candidates("A.java", src, &[1, 2].into());
        assert_eq!(c.len(), 1);
        assert_eq!(c[0].line, 2);
    }

    #[test]
    fn build_failures_are_invalid_not_killed() {
        assert_eq!(
            status(Language::Java, false, false, "[ERROR] COMPILATION ERROR : "),
            MutantStatus::Invalid
        );
        assert_eq!(
            status(Language::Java, false, false, "Tests run: 3, Failures: 1"),
            MutantStatus::Killed
        );
        assert_eq!(
            status(Language::Go, true, false, "ok"),
            MutantStatus::Survived
        );
    }
}
