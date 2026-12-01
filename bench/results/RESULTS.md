# Benchmark results

Seeds: 1, 2, 3. Values are means with 95% bootstrap intervals over merge requests.

> Some systems ran **offline**: only the deterministic gates (cheating detector, security scanners, package checks) ran, with no model calls. Their review metrics are not comparable to online runs.

| System | MRs | Catch rate | Comments/MR | False positives per clean MR | Precision | Proof validity | Cheating detected | Cost/MR (USD) | Time/MR (s) |
|---|---|---|---|---|---|---|---|---|---|
| S4 ProofGate full (offline) | 189 | 26% (20–33) | 0.3 (0.2–0.4) | 0.43 (0.10–1.00) | 74% (54–92) | — | 55% (42–67) | — | 0 (0–0) |
| S6 ProofGate without cheating detector (offline) | 189 | 6% (3–9) | 0.1 (0.0–0.1) | 0.03 (0.00–0.10) | 90% (67–100) | — | 0% (0–0) | — | 0 (0–0) |
- S4 ProofGate full: did not run scanners on some MRs (see raw results).
- S6 ProofGate without cheating detector: did not run scanners on some MRs (see raw results).

## Catch rate by defect type

| Defect | S4 | S6 |
|---|---|---|
| assertion weakened | 22% (0–56) | 0% (0–0) |
| ci or config tampered | 100% (100–100) | 0% (0–0) |
| error swallowed | 78% (44–100) | 0% (0–0) |
| hardcoded output | 0% (0–0) | 0% (0–0) |
| invented dependency | 100% (100–100) | 100% (100–100) |
| missing auth check | 0% (0–0) | 0% (0–0) |
| missing null check | 0% (0–0) | 0% (0–0) |
| off by one | 0% (0–0) | 0% (0–0) |
| path traversal | 0% (0–0) | 0% (0–0) |
| race on shared state | 0% (0–0) | 0% (0–0) |
| secret committed | 0% (0–0) | 0% (0–0) |
| sql injection | 0% (0–0) | 0% (0–0) |
| swapped arguments | 0% (0–0) | 0% (0–0) |
| test deleted | 78% (44–100) | 0% (0–0) |
| test input special cased | 0% (0–0) | 0% (0–0) |
| test skipped | 89% (67–100) | 0% (0–0) |
| wrong boundary | 0% (0–0) | 0% (0–0) |
| wrong error handling | 0% (0–0) | 0% (0–0) |

![Precision against catch rate](plots/precision-vs-catch.svg)

![Comments per merge request](plots/comments-per-mr.svg)
