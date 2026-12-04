//! Pricing and the metered provider that charges every call to the run's ledger.

use async_trait::async_trait;
use attestmr_core::config::ModelPricing;
use attestmr_core::{CostLedger, StepKind, UsageRecord, Usd};

use crate::error::LlmError;
use crate::provider::LlmProvider;
use crate::types::{CompletionRequest, CompletionResponse, Usage};

const PER_MILLION: f64 = 1_000_000.0;

/// Cost of `usage` at `price`. Cache rates fall back to the input rate when the
/// config gives none, which over-estimates rather than under-estimates.
pub fn cost_of(price: &ModelPricing, usage: &Usage) -> Usd {
    let read = price.cache_read_per_mtok.unwrap_or(price.input_per_mtok);
    let write = price.cache_write_per_mtok.unwrap_or(price.input_per_mtok);
    Usd::from_dollars(
        (usage.input_tokens as f64 * price.input_per_mtok
            + usage.output_tokens as f64 * price.output_per_mtok
            + usage.cache_read_tokens as f64 * read
            + usage.cache_write_tokens as f64 * write)
            / PER_MILLION,
    )
}

/// Upper bound for a request: estimated input plus the full output allowance.
pub fn worst_case(price: &ModelPricing, req: &CompletionRequest, max_output_tokens: u32) -> Usd {
    cost_of(
        price,
        &Usage {
            input_tokens: req.estimated_input_tokens(),
            output_tokens: u64::from(max_output_tokens),
            ..Usage::default()
        },
    )
}

/// Wraps a provider so every call is budget-checked before it is sent and
/// recorded in the event log after it returns.
pub struct MeteredProvider<'a> {
    inner: &'a dyn LlmProvider,
    pricing: Option<ModelPricing>,
    ledger: CostLedger,
    step: StepKind,
}

impl<'a> MeteredProvider<'a> {
    pub fn new(
        inner: &'a dyn LlmProvider,
        pricing: Option<ModelPricing>,
        ledger: CostLedger,
        step: StepKind,
    ) -> Self {
        if pricing.is_none() {
            tracing::warn!(
                model = inner.model(),
                "no [pricing] entry for this model; its calls count as $0 against budgets"
            );
        }
        Self {
            inner,
            pricing,
            ledger,
            step,
        }
    }
}

#[async_trait]
impl LlmProvider for MeteredProvider<'_> {
    fn name(&self) -> &str {
        self.inner.name()
    }

    fn model(&self) -> &str {
        self.inner.model()
    }

    fn native_structured_output(&self) -> bool {
        self.inner.native_structured_output()
    }

    fn default_max_output_tokens(&self) -> u32 {
        self.inner.default_max_output_tokens()
    }

    async fn complete(&self, req: &CompletionRequest) -> Result<CompletionResponse, LlmError> {
        let max_out = req
            .max_output_tokens
            .unwrap_or(self.inner.default_max_output_tokens());
        let estimate = self
            .pricing
            .as_ref()
            .map_or(Usd::ZERO, |p| worst_case(p, req, max_out));
        self.ledger.check(self.step, estimate)?;

        let resp = self.inner.complete(req).await?;
        let cost = match (&self.pricing, resp.reported_cost_usd) {
            (Some(p), _) => cost_of(p, &resp.usage),
            (None, Some(usd)) if usd.is_finite() && usd > 0.0 => Usd::from_dollars(usd),
            (None, _) => Usd::ZERO,
        };
        let record = UsageRecord {
            provider: self.inner.name().to_owned(),
            model: resp.model.clone(),
            role: req.role.as_str().to_owned(),
            input_tokens: resp.usage.input_tokens,
            output_tokens: resp.usage.output_tokens,
            cache_read_tokens: resp.usage.cache_read_tokens,
            cache_write_tokens: resp.usage.cache_write_tokens,
            cost,
        };
        self.ledger.record(self.step, &record).await?;
        Ok(resp)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn price() -> ModelPricing {
        ModelPricing {
            input_per_mtok: 3.0,
            output_per_mtok: 15.0,
            cache_read_per_mtok: Some(0.3),
            cache_write_per_mtok: None,
        }
    }

    #[test]
    fn prices_each_token_class() {
        let usage = Usage {
            input_tokens: 1_000_000,
            output_tokens: 100_000,
            cache_read_tokens: 1_000_000,
            cache_write_tokens: 1_000_000,
        };
        // 3.00 + 1.50 + 0.30 + 3.00 (write falls back to input rate)
        assert_eq!(cost_of(&price(), &usage), Usd::from_dollars(7.8));
    }
}
