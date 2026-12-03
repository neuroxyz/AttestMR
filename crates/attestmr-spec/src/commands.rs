//! `/attestmr ...` commands from merge-request comments.
//!
//! Comments are untrusted input. Only lines that start with `/attestmr` are
//! considered, arguments are validated strictly, and whether the author may
//! run a command is decided by the caller from forge identity, never from
//! anything the comment claims.

use std::sync::LazyLock;

use regex::Regex;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "command", rename_all = "snake_case")]
pub enum Command {
    Run,
    /// Review the merge request as it is now (review mode).
    Review,
    Approve {
        accept_open_items: bool,
    },
    Answer {
        requirement: String,
        question: Option<String>,
        text: String,
    },
    Dismiss {
        finding: String,
        reason: String,
    },
    Accept {
        finding: String,
    },
}

static REQ_ID: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(r"^REQ-\d{3,}$").ok());
static Q_ID: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(r"^Q\d+$").ok());
static FINDING_ID: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"^[A-Za-z][A-Za-z0-9_-]{0,63}$").ok());

fn matches(re: &LazyLock<Option<Regex>>, s: &str) -> bool {
    re.as_ref().is_some_and(|r| r.is_match(s))
}

/// Maximum length of free text (answers, reasons) taken from a comment.
const MAX_TEXT: usize = 4000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParseError(pub String);

impl std::fmt::Display for ParseError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// Every `/attestmr` command in a comment, in order. Lines inside fenced code
/// blocks or quotes are ignored, so quoting someone's command doesn't re-run it.
pub fn parse_comment(body: &str) -> Vec<Result<Command, ParseError>> {
    let mut out = Vec::new();
    let mut in_fence = false;
    for line in body.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            in_fence = !in_fence;
            continue;
        }
        if in_fence || trimmed.starts_with('>') {
            continue;
        }
        if let Some(rest) = trimmed.strip_prefix("/attestmr") {
            if rest.is_empty() || rest.starts_with(char::is_whitespace) {
                out.push(parse_command(rest.trim()));
            }
        }
    }
    out
}

fn parse_command(rest: &str) -> Result<Command, ParseError> {
    let (verb, args) = rest.split_once(char::is_whitespace).unwrap_or((rest, ""));
    let args = args.trim();
    let text = |t: &str| -> Result<String, ParseError> {
        if t.is_empty() {
            return Err(ParseError("missing text".into()));
        }
        if t.chars().count() > MAX_TEXT {
            return Err(ParseError(format!(
                "text is longer than {MAX_TEXT} characters"
            )));
        }
        Ok(t.to_owned())
    };
    match verb {
        "run" if args.is_empty() => Ok(Command::Run),
        "review" if args.is_empty() => Ok(Command::Review),
        "approve" => match args {
            "" => Ok(Command::Approve {
                accept_open_items: false,
            }),
            "accept-open-items" => Ok(Command::Approve {
                accept_open_items: true,
            }),
            other => Err(ParseError(format!(
                "unexpected argument to approve: {other:?}"
            ))),
        },
        "answer" => {
            let (req, rest) = args.split_once(char::is_whitespace).unwrap_or((args, ""));
            if !matches(&REQ_ID, req) {
                return Err(ParseError(format!(
                    "expected a requirement id like REQ-004, got {req:?}"
                )));
            }
            let rest = rest.trim();
            let (question, answer) = match rest.split_once(char::is_whitespace) {
                Some((q, a)) if matches(&Q_ID, q) => (Some(q.to_owned()), a.trim()),
                _ => (None, rest),
            };
            Ok(Command::Answer {
                requirement: req.to_owned(),
                question,
                text: text(answer)?,
            })
        }
        "dismiss" => {
            let (id, reason) = args.split_once(char::is_whitespace).unwrap_or((args, ""));
            if !matches(&FINDING_ID, id) {
                return Err(ParseError(format!("invalid finding id {id:?}")));
            }
            Ok(Command::Dismiss {
                finding: id.to_owned(),
                reason: text(reason.trim())
                    .map_err(|_| ParseError("dismiss needs a reason".into()))?,
            })
        }
        "accept" if matches(&FINDING_ID, args) => Ok(Command::Accept {
            finding: args.to_owned(),
        }),
        other => Err(ParseError(format!("unknown command {other:?}"))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_each_command() {
        let body = "Looks good.\n/attestmr approve\n/attestmr answer REQ-004 Q2 Half days count as 0.5.\n/attestmr answer REQ-010 Use calendar days\n/attestmr dismiss F-12 false positive in CLI entry point\n/attestmr run\n/attestmr accept F-3";
        let cmds: Vec<Command> = parse_comment(body)
            .into_iter()
            .map(Result::unwrap)
            .collect();
        assert_eq!(
            cmds,
            vec![
                Command::Approve {
                    accept_open_items: false
                },
                Command::Answer {
                    requirement: "REQ-004".into(),
                    question: Some("Q2".into()),
                    text: "Half days count as 0.5.".into()
                },
                Command::Answer {
                    requirement: "REQ-010".into(),
                    question: None,
                    text: "Use calendar days".into()
                },
                Command::Dismiss {
                    finding: "F-12".into(),
                    reason: "false positive in CLI entry point".into()
                },
                Command::Run,
                Command::Accept {
                    finding: "F-3".into()
                },
            ]
        );
    }

    #[test]
    fn quoted_and_fenced_commands_are_ignored() {
        let body = "> /attestmr approve\n```\n/attestmr approve\n```\nplease don't /attestmr approve inline";
        assert!(parse_comment(body).is_empty());
    }

    #[test]
    fn malformed_commands_are_errors() {
        for bad in [
            "/attestmr approve now",
            "/attestmr answer 4 text",
            "/attestmr answer REQ-004",
            "/attestmr dismiss F-1",
            "/attestmr dismiss ../../x reason",
            "/attestmr merge",
        ] {
            assert!(parse_comment(bad)[0].is_err(), "{bad}");
        }
        assert!(parse_comment("/attestmrapprove").is_empty());
    }
}
