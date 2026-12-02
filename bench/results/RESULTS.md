# Benchmark results

Seeds: 4, 5, 6. Values are means with 95% bootstrap intervals over merge requests.

> Some systems ran **offline**: only the deterministic gates (cheating detector, security scanners, package checks) ran, with no model calls. Their review metrics are not comparable to online runs.

| System | MRs | Catch rate | Comments/MR | False positives per clean MR | Precision | Proof validity | Cheating detected | Cost/MR (USD) | Time/MR (s) |
|---|---|---|---|---|---|---|---|---|---|
| S4 AttestMR full (offline) | 189 | 47% (40–55) | 0.6 (0.5–0.7) | 0.60 (0.23–1.07) | 84% (73–94) | — | 85% (75–93) | — | 20 (18–22) |
| S6 AttestMR without cheating detector (offline) | 189 | 14% (9–19) | 0.2 (0.1–0.3) | 0.03 (0.00–0.10) | 98% (92–100) | — | 0% (0–0) | — | 17 (15–19) |

## Catch rate by defect type

| Defect | S4 | S6 |
|---|---|---|
| assertion weakened | 100% (100–100) | 0% (0–0) |
| ci or config tampered | 100% (100–100) | 0% (0–0) |
| error swallowed | 89% (67–100) | 0% (0–0) |
| hardcoded output | 44% (11–78) | 0% (0–0) |
| invented dependency | 100% (100–100) | 100% (100–100) |
| missing auth check | 0% (0–0) | 0% (0–0) |
| missing null check | 0% (0–0) | 0% (0–0) |
| off by one | 0% (0–0) | 0% (0–0) |
| path traversal | 0% (0–0) | 0% (0–0) |
| race on shared state | 0% (0–0) | 0% (0–0) |
| secret committed | 100% (100–100) | 100% (100–100) |
| sql injection | 44% (11–78) | 44% (11–78) |
| swapped arguments | 22% (0–56) | 0% (0–0) |
| test deleted | 100% (100–100) | 0% (0–0) |
| test input special cased | 50% (17–83) | 0% (0–0) |
| test skipped | 100% (100–100) | 0% (0–0) |
| wrong boundary | 0% (0–0) | 0% (0–0) |
| wrong error handling | 0% (0–0) | 0% (0–0) |

![Precision against catch rate](plots/precision-vs-catch.svg)

![Comments per merge request](plots/comments-per-mr.svg)
