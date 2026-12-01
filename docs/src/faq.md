# FAQ

**Does AttestMR merge?** No. It opens a draft and marks it ready for review
when nothing blocks. A person merges.

**Which models can I use?**
- Anthropic, or anything behind an OpenAI-compatible API: OpenAI, vLLM,
  Ollama, LM Studio, OpenRouter.
- Give the hidden-test author and the reviewers different models from the
  coder. `attestmr` refuses identical test-author and coder models unless
  you pass `--allow-same-model`.

**Why does a comment need a proof?** Review bots are often noisy. A failing
test either shows the defect or it doesn't. Unproven findings that both
reviewers raise are still posted, as non-blocking questions.

**Can the coding agent see the hidden tests?** No. They are written from the
spec alone and sealed with age outside the repository. After a failure the
agent learns only the requirement and criterion that failed.

**What does a run cost?** It depends on the models and the change. Budgets
per run and per step are set in `[policy.budgets]`. Each report shows the
cost per role and model.

**How do I dismiss a false positive?** Comment
`/attestmr dismiss <id> <reason>`. The report is regenerated without
re-running anything. Recurring reasons can become repository conventions.

**Is my code sent anywhere?** Only to the model providers you configure,
and to package registries during dependency installation.
