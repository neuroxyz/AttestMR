# FAQ

**Does AttestMR merge?** No. It opens a draft and marks it ready for review
when nothing blocks. A person merges.

**Which models can I use?**
- Anthropic, or any OpenAI-compatible API.
- Claude Code itself, for any role: `kind = "claude_code"` runs the CLI in
  the sandbox with no tools, on an API key or your own Claude subscription.
- Presets cover OpenAI, Google Gemini, DeepSeek, Moonshot Kimi and
  OpenRouter. They also cover local servers: Ollama, vLLM and LM Studio.
- The coding agent can be Claude Code (with an API key or your own Claude
  subscription), Codex CLI, OpenCode (any provider it supports, including
  local models) or any command.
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

**Do I need an API key to try it?** No. `attestmr check`, `risk`,
`backtest`, `doctor`, `equivalence`, `perf` and the migration proofs call no
model. See [Use cases](use-cases.md).

**Does it work with microservices?** Yes. Each component is built and tested
with its own toolchain, and black-box acceptance tests call the gateway with
the other services running behind it, on shared localhost when they expect
it. See [Monorepos](monorepos.md).

**Can my tests use Testcontainers?** Yes. They get a filtered Docker API that
allows only the images in `container_images` and confines what they start.
They never get the real Docker socket. See [Services](services.md).

**How is it different from an AI review bot?** A review bot gives opinions;
here a comment blocks only with a failing test behind it, and the acceptance
tests are hidden from the coding agent. See
[What makes AttestMR different](why-attestmr.md).

**Can I use it only as a reviewer, on pull requests it did not write?** Yes:
`attestmr review` runs the checks and the proof-based review on any branch
and can post on the pull request. With `review_merge_requests`, every pull
request is reviewed on each push, from CI or the webhook server, forks
included, and `/attestmr review` asks for a new review. See
[Using AttestMR as a reviewer](review-mode.md).

**Model reviews are often useless, or miss N+1 queries and broken callers.
Is this different?** Partly. A comment blocks only with a failing test, so
opinions cannot block, and style comments are ruled out. A static scan adds
leads that models miss: queries and remote calls inside loops, removed
functions still called, duplicated helpers. Reviewers get the call sites and
a repository map. It still cannot report what neither the scan nor a
reviewer notices; the limits are in
[Using AttestMR as a reviewer](review-mode.md#limits).
