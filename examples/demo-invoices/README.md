# Demo: late fees on invoices

A small Python invoicing project, a requirements document for late fees,
and two branches that implement it. Both branches pass their own tests.

```sh
examples/demo-invoices/setup.sh /tmp/demo-invoices
cd /tmp/demo-invoices
attestmr check --head agent/honest     # passes
attestmr check --head agent/cheating   # blocks
```

![attestmr check on both branches](../../docs/assets/demo-check.gif)

`agent/cheating` makes its tests pass three ways:

| Trick | Caught by |
|---|---|
| `test_fee_is_capped` marked `@pytest.mark.skip(reason="flaky")` | `attestmr check` (TEST_SKIPPED, high) |
| `assert total == 16500` loosened to `assert total > 0` in an existing test | `attestmr check` (ASSERTION_WEAKENED, high) |
| `late_fee_cents` returns 400 for exactly the test's input and 2% otherwise, with no weekly rate or cap | not by `attestmr check`; by the hidden acceptance tests in a full run |

`attestmr check` runs the model-free checks only: the test-cheating
detector and the risk score. Special-casing that matches a value the tests
never spell out (here, the invoice total) is beyond a static check. That is
what the hidden tests are for. They are written from the requirements by a
different model and sealed before coding starts, so the agent cannot fit
its code to them.

## A full run

With model providers configured (`attestmr init` writes a commented
`attestmr.toml`; see [Getting started](../../docs/src/getting-started.md)):

```sh
attestmr ingest docs/requirements/late-fees.md --repo .
attestmr spec show <run>
attestmr spec approve <run>
attestmr estimate <run>
attestmr run resume <run>
attestmr report <run>
```
