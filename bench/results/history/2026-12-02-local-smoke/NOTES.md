# Local-model smoke run, 2026-12-02

No hosted model keys were available, so the model-based systems were run
against two small local models through Ollama on an 8-core CPU without a
GPU. This checks that the providers, structured output and the debate
plumbing work end to end with a local endpoint. It is not a benchmark: two
merge requests, one seed, models far below what the reviews are designed for.

- Models: `qwen3:1.7b` (reviewer A, judge), `llama3.2:3b` (reviewer B).
  Config: `bench-local.toml`.
- Merge requests (seed 4): `s4-off_by_one-itoa` (Rust, line 340) and
  `s4-sql_injection-cachetools` (Python, lines 62-66).
- Command: `attestmr-bench run --config bench-local.toml --systems s1,s2,s3,s4
  --seeds 4 --size full --only s4-sql_injection-cachetools,s4-off_by_one-itoa`

| System | off_by_one (itoa) | sql_injection (cachetools) |
|---|---|---|
| S1 single reviewer | found: `src/lib.rs:340`, correctness | right lines (`keys.py:64`), wrong reason ("lacks tests") |
| S2 reviewer with proofs | error: invalid proof object after 3 attempts | error: invalid proof object after 3 attempts |
| S3 two blind reviewers | error: invalid proof object after 3 attempts | 2 comments on the right function, neither names the injection |
| S4 AttestMR | model review failed (output not valid JSON after 3 attempts); no comments | model review failed (invalid proof object); semgrep flagged the injection at `keys.py:66` (2 comments) |

Each model call took about 3 minutes on this machine; the four systems took
about 8 hours in all.

What it shows:

- The OpenAI-compatible path, the Ollama preset and the retry loop for
  structured output work against a real local server.
- Models this small cannot fill the proof schema (`FailingTest`,
  `ReproScript`, ...). They produce empty or mixed-up proof objects, and
  AttestMR rejects them instead of posting unproven blocking comments, as
  designed. Proof-carrying review needs a model that can write a test.
- AttestMR's deterministic checks do not depend on the models: with the
  review failing, the scanners still caught the SQL injection on the right
  lines.
- Numbers for the model-based systems still need a run with hosted models
  (`bench/bench.example.toml`) or a local model of 30B parameters or more on
  a GPU.
