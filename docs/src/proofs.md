# Proofs

A reviewer's finding blocks the merge request only if it carries a proof
that AttestMR can run.

| Proof | What it is | Example |
|---|---|---|
| `FailingTest` | A test that should pass if the code were correct. | `assert total([1, 2]) == 3` |
| `ReproScript` | A command plus files and the signal expected on the broken code: an exit code, or text in the output. | a request that returns 500 |
| `Counterexample` | A function, an input, the expected output and the property it breaks. AttestMR turns it into a unit test. | `slugify("Café")` should return `"cafe"` |
| `ScannerRef` | Points at a security finding, ideally with an exploit test. | `SEC-1a2b` plus a path-traversal test |
| `None` | Allowed only for maintainability and API-contract remarks. Never blocking. | naming |

## Verification

Proofs run in the sandbox with the network off.

1. The proof must **fail on the branch** because of an assertion or the
   expected signal. An import error, syntax error, timeout or missing
   fixture does not count. An invalid proof gets one repair attempt by the
   same reviewer, then is dropped.
2. For regressions, the same proof must **pass on the base** commit.
3. Each proof runs three times. If the results differ, it is rejected as
   flaky.
4. Another model checks that the assertion matches the **requirement the
   proof cites**. A proof with the wrong expected value is rejected.

## Tiers

| Tier | Meaning | On the MR |
|---|---|---|
| PROVEN | A verified proof, from either reviewer | Blocking inline comment with the proof |
| AGREED | Both reviewers raised it, without proof | Non-blocking question |
| DISPUTED | One raised it and the other argued against it | "Reviewers disagree" section |
| SOLO_UNPROVEN | One reviewer, no proof | Not posted; kept in the event log |

## After the review

`attestmr verify` re-runs every PROVEN proof on the branch as it is now. A
proof that passes means the defect was fixed: the finding stops blocking,
and the report says which commit fixed it. A proof that still fails keeps
blocking. Run it in CI on every push to the work branch; see
[CI and webhooks](ci.md).
