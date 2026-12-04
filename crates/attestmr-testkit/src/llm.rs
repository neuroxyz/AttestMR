//! A scripted LLM provider.
//!
//! Responses are keyed by role and, optionally, by the exact prompt hash
//! (`CompletionRequest::prompt_hash`). Exact matches win over role-wide
//! responses. Each scripted response is used once, so a test fails loudly if
//! code makes more calls than expected.

use std::collections::{BTreeMap, VecDeque};
use std::sync::{Mutex, PoisonError};

use async_trait::async_trait;
use attestmr_core::Role;
use attestmr_llm::{
    CompletionRequest, CompletionResponse, LlmError, LlmProvider, StopReason, Usage,
};

#[derive(Debug, Clone)]
enum Scripted {
    Text(String),
    Truncated(String),
    Refusal(String),
    HttpError(u16),
}

#[derive(Debug, Default)]
pub struct FakeLlm {
    name: String,
    model: String,
    native: bool,
    reported_cost_usd: Option<f64>,
    exact: Mutex<BTreeMap<(Role, String), VecDeque<Scripted>>>,
    by_role: Mutex<BTreeMap<Role, VecDeque<Scripted>>>,
    calls: Mutex<Vec<CompletionRequest>>,
}

impl FakeLlm {
    pub fn new(model: &str) -> Self {
        Self {
            name: "fake".to_owned(),
            model: model.to_owned(),
            ..Self::default()
        }
    }

    /// Each answer carries this cost, as a provider that reports its own would.
    pub fn with_reported_cost(mut self, usd: f64) -> Self {
        self.reported_cost_usd = Some(usd);
        self
    }

    pub fn with_native_structured_output(mut self) -> Self {
        self.native = true;
        self
    }

    /// Response for one exact prompt.
    pub fn on_prompt(&self, role: Role, prompt_hash: &str, text: &str) -> &Self {
        self.push_exact(role, prompt_hash, Scripted::Text(text.to_owned()))
    }

    /// Next response for any prompt from `role`.
    pub fn on_role(&self, role: Role, text: &str) -> &Self {
        self.push_role(role, Scripted::Text(text.to_owned()))
    }

    /// Next response for `role` stops at the token limit.
    pub fn truncated(&self, role: Role, text: &str) -> &Self {
        self.push_role(role, Scripted::Truncated(text.to_owned()))
    }

    pub fn refuse(&self, role: Role, message: &str) -> &Self {
        self.push_role(role, Scripted::Refusal(message.to_owned()))
    }

    pub fn http_error(&self, role: Role, status: u16) -> &Self {
        self.push_role(role, Scripted::HttpError(status))
    }

    /// Every request received, in order.
    pub fn calls(&self) -> Vec<CompletionRequest> {
        lock(&self.calls).clone()
    }

    /// Responses scripted but never used.
    pub fn unused(&self) -> usize {
        lock(&self.exact).values().map(VecDeque::len).sum::<usize>()
            + lock(&self.by_role)
                .values()
                .map(VecDeque::len)
                .sum::<usize>()
    }

    fn push_exact(&self, role: Role, hash: &str, s: Scripted) -> &Self {
        lock(&self.exact)
            .entry((role, hash.to_owned()))
            .or_default()
            .push_back(s);
        self
    }

    fn push_role(&self, role: Role, s: Scripted) -> &Self {
        lock(&self.by_role).entry(role).or_default().push_back(s);
        self
    }

    fn next(&self, req: &CompletionRequest) -> Option<Scripted> {
        let hash = req.prompt_hash();
        if let Some(s) = lock(&self.exact)
            .get_mut(&(req.role, hash))
            .and_then(VecDeque::pop_front)
        {
            return Some(s);
        }
        lock(&self.by_role)
            .get_mut(&req.role)
            .and_then(VecDeque::pop_front)
    }
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

#[async_trait]
impl LlmProvider for FakeLlm {
    fn name(&self) -> &str {
        &self.name
    }

    fn model(&self) -> &str {
        &self.model
    }

    fn native_structured_output(&self) -> bool {
        self.native
    }

    fn default_max_output_tokens(&self) -> u32 {
        4096
    }

    async fn complete(&self, req: &CompletionRequest) -> Result<CompletionResponse, LlmError> {
        lock(&self.calls).push(req.clone());
        let scripted = self.next(req).ok_or_else(|| LlmError::Decode {
            provider: self.name.clone(),
            message: format!(
                "FakeLlm has no scripted response for role {} and prompt hash {}",
                req.role,
                req.prompt_hash()
            ),
        })?;
        let (text, stop) = match scripted {
            Scripted::Text(t) => (t, StopReason::EndTurn),
            Scripted::Truncated(t) => (t, StopReason::MaxTokens),
            Scripted::Refusal(m) => {
                return Err(LlmError::Refused {
                    provider: self.name.clone(),
                    message: m,
                })
            }
            Scripted::HttpError(status) => {
                return Err(LlmError::Http {
                    provider: self.name.clone(),
                    status,
                    kind: "fake".to_owned(),
                    message: "scripted failure".to_owned(),
                })
            }
        };
        Ok(CompletionResponse {
            usage: Usage {
                input_tokens: req.estimated_input_tokens(),
                output_tokens: (text.len() as u64).div_ceil(4),
                ..Usage::default()
            },
            text,
            model: self.model.clone(),
            stop,
            reported_cost_usd: self.reported_cost_usd,
        })
    }
}
