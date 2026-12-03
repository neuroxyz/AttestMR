//! Two security mistakes scanners often miss when the input is a plain
//! function argument rather than a web framework's request object:
//! - SQL assembled by interpolating or concatenating a value;
//! - a file path built from a function's parameter with no check that it
//!   stays inside the intended folder.
//!
//! Leads, like the rest of the static scan: reported on changed lines and
//! handed to the reviewers to prove with an exploit test.

use std::sync::LazyLock;

use regex::Regex;
use serde::{Deserialize, Serialize};

use crate::blindspots::{is_source, is_test_path};
use crate::cheating::FileVersions;
use crate::diff::ChangedLines;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SecurityLeadKind {
    SqlFromValue,
    PathFromParameter,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SecurityLead {
    pub file: String,
    pub line: u32,
    pub kind: SecurityLeadKind,
    pub evidence: String,
}

static SQL: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(r"(?i)\b(select\s+[\w*,.\s]+?\s+from\s|insert\s+into\s|update\s+\w+\s+set\s|delete\s+from\s)").ok()
});

/// Ways a value is spliced into a string, per language family.
static SPLICE: LazyLock<Vec<Regex>> = LazyLock::new(|| {
    [
        r#"\bf"[^"]*\{[^}]+\}|\bf'[^']*\{[^}]+\}"#, // Python f-string
        r#"["']\s*\.format\("#,                     // str.format
        r#"["']\s*%\s*[\w(]"#,                      // "..." % value
        r#"["']\s*\+\s*[\w$(]|[\w)\]]\s*\+\s*["']"#, // concatenation
        r"`[^`]*\$\{[^}]+\}[^`]*`",                 // template literal
        r"\bformat!\(",                             // Rust
        r"\b(fmt\.)?Sprintf\(",                     // Go
        r"\bString\.format\(",                      // Java
        r"\bsprintf\(",                             // PHP, C
        r#""[^"]*\$\w+[^"]*""#,                     // PHP interpolation
        r#"["']\s*\.\s*\$\w+"#,                     // PHP concatenation
        r##""[^"]*#\{[^}]+\}[^"]*""##,              // Ruby interpolation
        r#"\$"[^"]*\{[^}]+\}"#,                     // C# interpolation
    ]
    .iter()
    .filter_map(|p| Regex::new(p).ok())
    .collect()
});

/// Placeholders mean the value goes in as a parameter, not as text.
static PLACEHOLDER: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r#"(=\s*|\(\s*|,\s*)(\?|\$\d+|:\w+|@\w+|%s)\b"#).ok());

static FILE_ACCESS: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(
        r"\b(open|io\.open|codecs\.open|send_file|send_from_directory|readFile|readFileSync|writeFile|writeFileSync|createReadStream|createWriteStream|read_to_string|File::open|File::create|fs::read|fs::write|fs::remove_file|new\s+File|Files\.\w+|os\.Open|os\.ReadFile|os\.Create|os\.WriteFile|ioutil\.ReadFile|file_get_contents|file_put_contents|fopen|readfile|unlink|File\.(?:read|open|write)|FileStream|File\.ReadAll\w*|File\.WriteAll\w*)\s*\(",
    )
    .ok()
});

/// Checks that a path stays where it should, near the access.
const SANITIZERS: &[&str] = &[
    "..",
    "secure_filename",
    "basename",
    "normpath",
    "realpath",
    "abspath",
    "canonicalize",
    "starts_with(",
    "startsWith(",
    "is_relative_to",
    "relative_to(",
    "HasPrefix",
    "str_starts_with",
    "GetFullPath",
    "normalize()",
    "path.Clean",
    "filepath.Clean",
    "toRealPath",
    "safe_join",
    "commonpath",
];

static PARAMS: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(r"^\s*(?:(?:pub(?:\([^)]*\))?|export|public|private|protected|static|async|final|def|fn|func|function)\s+)+(?:\([^)]*\)\s*)?[\w<>\[\],.?\s]*?\b\w+\s*(?:<[^>]*>)?\(([^)]*)\)").ok()
});

/// The parameter names of the function around `at`, from its signature.
fn parameters(lines: &[&str], at: usize) -> Vec<String> {
    let Some(re) = PARAMS.as_ref() else {
        return Vec::new();
    };
    for i in (at.saturating_sub(40)..=at).rev() {
        let Some(c) = lines.get(i).and_then(|l| re.captures(l)) else {
            continue;
        };
        return c[1]
            .split(',')
            .filter_map(|p| {
                let p = p.trim().trim_start_matches(['&', '*', '$']);
                // `name: Type`, `Type name`, `name=default`, `mut name`.
                let p = p.trim_start_matches("mut ");
                let name = if p.contains(':') {
                    p.split(':').next()
                } else {
                    p.split_whitespace().last()
                }?;
                let name = name.split('=').next()?.trim().trim_start_matches('$');
                (name.len() >= 2 && !matches!(name, "self" | "cls" | "this"))
                    .then(|| name.to_owned())
            })
            .collect();
    }
    Vec::new()
}

pub fn security_leads(files: &[FileVersions], changed: &ChangedLines) -> Vec<SecurityLead> {
    let (Some(sql), Some(access), Some(placeholder)) =
        (SQL.as_ref(), FILE_ACCESS.as_ref(), PLACEHOLDER.as_ref())
    else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for f in files {
        let (Some(head), Some(touched)) = (&f.head, changed.files.get(&f.path)) else {
            continue;
        };
        if !is_source(&f.path)
            || is_test_path(&f.path)
            || crate::blindspots::batch_or_dev_path(&f.path)
        {
            continue;
        }
        let lines: Vec<&str> = head.lines().collect();
        for (i, raw) in lines.iter().enumerate() {
            let n = i as u32 + 1;
            if !touched.contains(&n) {
                continue;
            }
            let line = raw.trim();
            if line.starts_with("//") || line.starts_with('#') || line.starts_with('*') {
                continue;
            }
            if sql.is_match(line)
                && SPLICE.iter().any(|r| r.is_match(line))
                && !placeholder.is_match(line)
            {
                out.push(SecurityLead {
                    file: f.path.clone(),
                    line: n,
                    kind: SecurityLeadKind::SqlFromValue,
                    evidence: line.chars().take(160).collect(),
                });
                continue;
            }
            if access.is_match(line) {
                let params = parameters(&lines, i);
                let uses_param = params.iter().any(|p| {
                    Regex::new(&format!(r"\b{}\b", regex::escape(p)))
                        .is_ok_and(|r| r.is_match(line))
                });
                // A path from the caller, joined or interpolated with a folder.
                let joined = ["join", "+", "${", "{", "/", "resolve(", "format!"]
                    .iter()
                    .any(|j| line.contains(j));
                if !uses_param || !joined {
                    continue;
                }
                let from = i.saturating_sub(15);
                let to = (i + 5).min(lines.len());
                let checked = lines[from..to]
                    .iter()
                    .any(|l| SANITIZERS.iter().any(|s| l.contains(s)));
                if !checked {
                    out.push(SecurityLead {
                        file: f.path.clone(),
                        line: n,
                        kind: SecurityLeadKind::PathFromParameter,
                        evidence: line.chars().take(160).collect(),
                    });
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(path: &str, src: &str) -> Vec<SecurityLeadKind> {
        let f = FileVersions {
            path: path.into(),
            base: None,
            head: Some(src.into()),
        };
        let changed = ChangedLines {
            files: [(path.to_owned(), (1..=src.lines().count() as u32).collect())].into(),
            ..Default::default()
        };
        security_leads(&[f], &changed)
            .into_iter()
            .map(|l| l.kind)
            .collect()
    }

    #[test]
    fn sql_spliced_from_a_value_is_found_in_several_languages() {
        for (path, src) in [
            ("shop/repo.py", "def find(conn, name):\n    q = f\"SELECT * FROM users WHERE name = '{name}'\"\n"),
            ("src/repo.ts", "export function find(db, name) {\n  return db.query(`SELECT * FROM users WHERE name = '${name}'`);\n}\n"),
            ("src/repo.rs", "pub fn q(name: &str) -> String {\n    format!(\"SELECT * FROM users WHERE name = '{}'\", name)\n}\n"),
            ("repo/find.go", "func Find(name string) string {\n\treturn fmt.Sprintf(\"SELECT * FROM users WHERE name = '%s'\", name)\n}\n"),
            ("src/main/java/Repo.java", "class Repo {\n  String q(String name) { return \"SELECT * FROM users WHERE name = '\" + name + \"'\"; }\n}\n"),
            ("app/Repo.php", "<?php\nfunction find($name) { return \"SELECT * FROM users WHERE name = '$name'\"; }\n"),
        ] {
            assert_eq!(run(path, src), [SecurityLeadKind::SqlFromValue], "{path}");
        }
        // Parameters are fine.
        assert!(run("shop/repo.py", "def find(conn, name):\n    conn.execute(\"SELECT * FROM users WHERE name = %s\", (name,))\n").is_empty());
        assert!(run("src/repo.ts", "export function find(db, name) {\n  return db.query('SELECT * FROM users WHERE name = $1', [name]);\n}\n").is_empty());
    }

    #[test]
    fn paths_from_parameters_without_a_check_are_found() {
        for (path, src) in [
            ("shop/files.py", "def read_attachment(base_dir, name):\n    with open(os.path.join(base_dir, name)) as f:\n        return f.read()\n"),
            ("src/files.ts", "export async function read(baseDir: string, name: string) {\n  return readFile(`${baseDir}/${name}`, 'utf8');\n}\n"),
            ("src/files.rs", "pub fn read(base: &Path, name: &str) -> io::Result<String> {\n    std::fs::read_to_string(base.join(name))\n}\n"),
        ] {
            assert_eq!(run(path, src), [SecurityLeadKind::PathFromParameter], "{path}");
        }
        // Checked: the resolved path must stay inside the folder.
        assert!(run("shop/files.py", "def read_attachment(base_dir, name):\n    path = os.path.realpath(os.path.join(base_dir, name))\n    if not path.startswith(base_dir):\n        raise ValueError(name)\n    with open(path) as f:\n        return f.read()\n").is_empty());
        // A constant path is not from the caller.
        assert!(run("shop/files.py", "def load():\n    with open(os.path.join(BASE, \"settings.json\")) as f:\n        return f.read()\n").is_empty());
    }
}
