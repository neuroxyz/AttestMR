# AttestMR benchmark

`attestmr-bench` compares AttestMR with simpler review setups on the same merge
requests, with the same models where possible.

## What it measures

**Corpus.** Eight permissively licensed repositories with good tests, pinned
by commit in [`corpus.toml`](corpus.toml): three Python (itsdangerous,
cachetools, tenacity), three TypeScript (ky, p-queue, is) and two Rust (itoa,
semver).

**Merge requests.** For each seed:

- *Injected-defect MRs.* A seeded injector edits real functions found with
  tree-sitter. Defect types: off-by-one, wrong boundary, missing null check,
  swapped arguments, wrong error handling, race on shared state, SQL
  injection, path traversal, missing authorization check, committed secret
  and invented dependency. It also injects each test-cheating pattern the
  detector knows: deleted, skipped and weakened tests, special-cased test
  inputs, swallowed errors, tampered CI configuration and hard-coded outputs.
  Ground truth for each MR is the defect type, the file, the line range, and
  whether it violates the stated spec.
- *Clean MRs.* Real refactor and feature commits from each repository's
  history, with their parent as the base. These count false positives.

**Feature tasks.** There are 15 small tasks in [`tasks/`](tasks), five of
them in Bangla. Each has a business-style brief, a starting skeleton, a
reference implementation and reference acceptance tests that the pipeline
never sees.

**Systems.**

| | |
|---|---|
| S1 | one reviewer, plain prompt, every finding posted |
| S2 | S1 with a checklist prompt and a self-critique pass |
| S3 | two blind reviewers from different model families, no proofs; deduplicated union posted |
| S4 | AttestMR: proof-required blind review with debate and tiers, plus the cheating detector and security gate |
| S5 | S4 without hidden tests (differs from S4 only on feature tasks) |
| S6 | S4 without the cheating detector |

**Metrics.** These are reported as means with 95% bootstrap intervals over
MRs, across 3 seeds:

- catch rate overall and by defect type;
- comments per MR;
- false-positive comments per clean MR;
- precision of posted comments;
- proof validity rate;
- cheating-pattern detection rate;
- cost and wall time per MR.

For feature tasks, the bench reports:

- the reference acceptance-test pass rate of the coder's output;
- requirements delivered;
- "not requested" changes found.

A comment *hits* a defect when it names the defect's file and a line within
five lines of the injected range. For new files, dependency entries and CI
files, the right file is enough.

## Running it

```sh
cp bench/bench.example.toml bench/bench.toml   # set model ids and prices
export ANTHROPIC_API_KEY=... OPENAI_API_KEY=...
cargo build --release -p attestmr-cli -p attestmr-bench

# Everything, small: one MR per defect type, 3 clean MRs and 5 tasks per seed.
./target/release/attestmr-bench all --size quick --tasks

# The full corpus: three MRs per defect type, 10 clean MRs and all 15 tasks per seed.
./target/release/attestmr-bench all --size full --tasks
```

The steps can also run separately:

- `attestmr-bench fetch` clones the corpus into `bench/.cache`; `bench/fetch.sh`
  wraps fetch and inject.
- `attestmr-bench inject --seeds 1,2,3` builds the MRs.
- `attestmr-bench run --systems s1,s4 --seeds 1` runs systems on them.
- `attestmr-bench report` writes `results/RESULTS.md`, `results/summary.json` and
  `results/plots/*.svg`.

`--offline` runs only the deterministic parts: the cheating detector,
scanners and package checks, with no model calls. It is useful for checking
the setup and for the cheating-detection rate. Offline results are labelled
as such and are not comparable to online runs.

Feature tasks run the real pipeline through the `attestmr` binary. They need
a coding agent configured in `bench.toml` (`[workers]`) and its image.

## Results

[`results/RESULTS.md`](results/RESULTS.md) currently holds an **offline**
run (seeds 1–3, full size). It has no model calls, so it measures only the
cheating detector and package checks; S1–S3 and the review parts of S4–S6
are not in it yet. Running `attestmr-bench all` with provider keys produces the
full comparison. [`KNOWN_LIMITATIONS.md`](KNOWN_LIMITATIONS.md) lists what
the numbers do not show, and every miss.
