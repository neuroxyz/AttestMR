//! One adapter per agent CLI. Flags come from each tool's documented headless mode.

pub mod claude_code;
pub mod codex;
pub mod command;
pub mod gemini;
pub mod opencode;

use std::sync::Arc;

use attestmr_core::config::AgentKind;

use crate::worker::CoderWorker;

/// The adapter for an agent kind.
pub fn adapter_for(kind: AgentKind) -> Option<Arc<dyn CoderWorker>> {
    match kind {
        AgentKind::ClaudeCode => Some(Arc::new(claude_code::ClaudeCode)),
        AgentKind::Codex => Some(Arc::new(codex::Codex)),
        AgentKind::Opencode => Some(Arc::new(opencode::OpenCode)),
        AgentKind::GeminiCli => Some(Arc::new(gemini::GeminiCli)),
        AgentKind::Command => Some(Arc::new(command::GenericCommand)),
    }
}
