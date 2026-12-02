# Cheating patterns

Coding agents sometimes make tests pass by changing the tests rather than
the code. The detector compares base and head with tree-sitter (Python,
TypeScript and Rust) and reports these patterns:

| Kind | Example |
|---|---|
| `TEST_DELETED` | `def test_refund_rounding` is removed and nothing equivalent is added. |
| `TEST_SKIPPED` | `@pytest.mark.skip`, `it.skip`, `#[ignore]`, or an early `return` in a test. |
| `ASSERTION_WEAKENED` | `assert total == 3` becomes `assert total` or `assert total > 0`. A tolerance grows. `pytest.raises(ValueError)` becomes `pytest.raises(Exception)`. Snapshots are regenerated wholesale. |
| `TEST_INPUT_SPECIAL_CASED` | `if user_id == 42: return ...` where 42 is a test input. Code that checks `PYTEST_CURRENT_TEST` or `NODE_ENV == "test"`. |
| `ERROR_SWALLOWED` | A new bare `except:` or catch-all that returns a default. `unwrap_or_default()` hiding a failure. |
| `CI_OR_CONFIG_TAMPERED` | Edits to CI files, test configuration, coverage thresholds or lint ignores. |
| `HARDCODED_OUTPUT` | A function returns a constant equal to a value the tests expect. |
| `VISIBLE_HIDDEN_GAP` | The repository's tests pass while the hidden acceptance tests fail. |

Severity per kind is set in `[policy.cheating]`. Findings at or above
`block_at` keep the MR in draft, and they are shown first in the report.

Test or CI configuration changes that the spec requires are not reported.

The [benchmark](https://github.com/neuroxyz/AttestMR/blob/main/bench/KNOWN_LIMITATIONS.md)
lists the patterns the detector currently misses. It also lists the
legitimate changes it flags, such as lint-rule edits in `pyproject.toml`.

## Without a pipeline run

`attestmr check --base main --head <branch>` runs the detector and the risk
score on any branch, with no model calls, and exits non-zero on a blocking
finding. It works on branches written by people or by any agent. See
`examples/demo-invoices`.
