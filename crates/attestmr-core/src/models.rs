//! Telling models apart for the independence checks, across the names the
//! same model goes by: full ids, router prefixes and the CLI's short aliases.

use crate::config::AgentKind;

/// Claude Code's short names for Claude models.
const CLAUDE_ALIASES: &[&str] = &["sonnet", "opus", "haiku", "fable", "opusplan"];

fn base(model: &str) -> String {
    let m = model.trim().to_ascii_lowercase();
    let m = m.rsplit('/').next().unwrap_or(&m).to_owned();
    // Context-window suffixes name the same model.
    m.trim_end_matches("[1m]").to_owned()
}

/// Model family: the model id's first word ("claude", "gpt", "qwen3", ...).
pub fn model_family(model: &str) -> String {
    let b = base(model);
    let first = b
        .split(['-', ':', '.', '_'])
        .next()
        .unwrap_or(&b)
        .to_owned();
    if CLAUDE_ALIASES.contains(&first.as_str()) {
        "claude".into()
    } else {
        first
    }
}

/// Whether two model names can be the same model: equal ids, or a short
/// alias and a full id of that line (`sonnet` and `claude-sonnet-5-5`).
pub fn same_model(a: &str, b: &str) -> bool {
    let (a, b) = (base(a), base(b));
    if a == b {
        return true;
    }
    let alias_of = |alias: &str, full: &str| {
        CLAUDE_ALIASES.contains(&alias) && full.split(['-', '.']).any(|w| w == alias)
    };
    alias_of(&a, &b) || alias_of(&b, &a)
}

/// The family an agent CLI uses when no model is configured, when known.
pub fn default_agent_family(kind: AgentKind) -> Option<&'static str> {
    match kind {
        AgentKind::ClaudeCode => Some("claude"),
        AgentKind::Codex => Some("gpt"),
        AgentKind::GeminiCli => Some("gemini"),
        AgentKind::Opencode | AgentKind::Command => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_of_one_model_match_and_others_do_not() {
        assert!(same_model("sonnet", "claude-sonnet-5-5"));
        assert!(same_model("claude-opus-5-5", "anthropic/claude-opus-5-5"));
        assert!(same_model("opus[1m]", "claude-opus-5-5"));
        assert!(same_model("Claude-Opus-5-5", "claude-opus-5-5"));
        assert!(!same_model("sonnet", "claude-opus-5-5"));
        assert!(!same_model("gpt-5.5", "gpt-5.5-mini"));
        assert_eq!(model_family("opus"), "claude");
        assert_eq!(model_family("openrouter/qwen3-coder:32b"), "qwen3");
        assert_eq!(model_family("gpt-5.5"), "gpt");
    }
}
