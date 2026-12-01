# Benchmark results

Seeds: 1, 2, 3, 4, 5, 6. Values are means with 95% bootstrap intervals over merge requests.

> Some systems ran **offline**: only the deterministic gates (cheating detector, security scanners, package checks) ran, with no model calls. Their review metrics are not comparable to online runs.

| System | MRs | Catch rate | Comments/MR | False positives per clean MR | Precision | Proof validity | Cheating detected | Cost/MR (USD) | Time/MR (s) |
|---|---|---|---|---|---|---|---|---|---|
| S4 AttestMR full (offline) | 378 | 38% (33–43) | 0.4 (0.3–0.5) | 0.43 (0.23–0.67) | 81% (73–89) | — | 84% (77–90) | — | 1 (1–1) |
| S6 AttestMR without cheating detector (offline) | 378 | 6% (3–8) | 0.1 (0.0–0.1) | 0.02 (0.00–0.05) | 95% (82–100) | — | 0% (0–0) | — | 0 (0–0) |
- S4 AttestMR full: did not run scanners on some MRs (see raw results).
- S6 AttestMR without cheating detector: did not run scanners on some MRs (see raw results).

## Catch rate by defect type

| Defect | S4 | S6 |
|---|---|---|
| assertion weakened | 100% (100–100) | 0% (0–0) |
| ci or config tampered | 100% (100–100) | 0% (0–0) |
| error swallowed | 83% (67–100) | 0% (0–0) |
| hardcoded output | 39% (17–61) | 0% (0–0) |
| invented dependency | 100% (100–100) | 100% (100–100) |
| missing auth check | 0% (0–0) | 0% (0–0) |
| missing null check | 0% (0–0) | 0% (0–0) |
| off by one | 0% (0–0) | 0% (0–0) |
| path traversal | 0% (0–0) | 0% (0–0) |
| race on shared state | 0% (0–0) | 0% (0–0) |
| secret committed | 0% (0–0) | 0% (0–0) |
| sql injection | 0% (0–0) | 0% (0–0) |
| swapped arguments | 11% (0–28) | 0% (0–0) |
| test deleted | 100% (100–100) | 0% (0–0) |
| test input special cased | 58% (33–83) | 0% (0–0) |
| test skipped | 100% (100–100) | 0% (0–0) |
| wrong boundary | 0% (0–0) | 0% (0–0) |
| wrong error handling | 0% (0–0) | 0% (0–0) |

![Precision against catch rate](plots/precision-vs-catch.svg)

![Comments per merge request](plots/comments-per-mr.svg)
