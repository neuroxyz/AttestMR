# Benchmark results

Seeds: 4, 5, 6. Values are means with 95% bootstrap intervals over merge requests.

> Some systems ran **offline**: only the deterministic gates (cheating detector, security scanners, package checks) ran, with no model calls. Their review metrics are not comparable to online runs.

| System | MRs | Catch rate | Comments/MR | False positives per clean MR | Precision | Proof validity | Cheating detected | Cost/MR (USD) | Time/MR (s) |
|---|---|---|---|---|---|---|---|---|---|
| S4 AttestMR full (offline) | 189 | 67% (59–74) | 0.8 (0.6–0.9) | 0.37 (0.13–0.70) | 92% (85–98) | — | 85% (75–93) | — | 10 (10–11) |
| S6 AttestMR without cheating detector (offline) | 189 | 33% (26–41) | 0.4 (0.3–0.5) | 0.03 (0.00–0.10) | 99% (96–100) | — | 0% (0–0) | — | 10 (10–11) |

## Catch rate by defect type

| Defect | S4 | S6 |
|---|---|---|
| assertion weakened | 100% (100–100) | 0% (0–0) |
| ci or config tampered | 100% (100–100) | 0% (0–0) |
| error swallowed | 89% (67–100) | 0% (0–0) |
| hardcoded output | 44% (11–78) | 0% (0–0) |
| invented dependency | 100% (100–100) | 100% (100–100) |
| missing auth check | 100% (100–100) | 100% (100–100) |
| missing null check | 89% (67–100) | 89% (67–100) |
| off by one | 0% (0–0) | 0% (0–0) |
| path traversal | 100% (100–100) | 100% (100–100) |
| race on shared state | 0% (0–0) | 0% (0–0) |
| secret committed | 100% (100–100) | 100% (100–100) |
| sql injection | 100% (100–100) | 100% (100–100) |
| swapped arguments | 22% (0–56) | 0% (0–0) |
| test deleted | 100% (100–100) | 0% (0–0) |
| test input special cased | 50% (17–83) | 0% (0–0) |
| test skipped | 100% (100–100) | 0% (0–0) |
| wrong boundary | 0% (0–0) | 0% (0–0) |
| wrong error handling | 0% (0–0) | 0% (0–0) |

![Precision against catch rate](plots/precision-vs-catch.svg)

![Comments per merge request](plots/comments-per-mr.svg)
