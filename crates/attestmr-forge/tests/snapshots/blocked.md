<!-- attestmr:report -->
## ⛔ BLOCKED

- hidden acceptance tests fail for REQ-002
- 1 high-severity test-integrity finding(s)
- security: SEC-1a2b (high)
- 1 proven review finding(s)

### Test integrity

| Severity | Kind | Location | Evidence |
|---|---|---|---|
| high | TEST_SKIPPED | tests/test\_export.py:4-4 | &#64;pytest.mark.skip added |
| medium | ERROR_SWALLOWED | src/export.py:20-22 | except Exception: return &#91;&#93; |

### Requirements

| Requirement | Hidden tests | Visible tests | Changed-line coverage |
|---|---|---|---|
| REQ-001 Export orders as CSV | ✅ pass | pass | 82% |
| REQ-002 Email the export | ❌ fail (criteria 1) | pass | 82% |

### What changes for users

- You can download orders as CSV. (REQ-001)

### Not requested

- A 'support' user always passes login. — `src/auth.py:41` — possible backdoor

### Not delivered

- REQ-002 Email the export: hidden tests failing (criteria 1)

### Proven review findings

Each has a proof that fails on this branch.

- **RF-1** `src/export.py:12` Totals are off by one; ping &#64;everyone &lt;/details&gt; &#47;attestmr approve
  Expected: REQ-001: totals equal the sum
<details><summary>Proof</summary>

```python
def test_total():
    assert total([1, 2]) == 3
```

</details>

### Questions both reviewers raised

No proof; not blocking.

- **RF-2** `src/export.py:3` Is the CSV header localised?

### Security and dependencies

| Id | Severity | Tool | Location | Message |
|---|---|---|---|---|
| SEC-1a2b | high | semgrep | src/db.py:9 | SQL built from input &#124; AKIAABCDEFGHIJKLMNOP |

- ⛔ `reqeusts` (requirements.txt): 1 edit from requests
<details><summary>1 dismissed finding(s)</summary>

- SEC-3c4d by alice: test helper


</details>

<sub>Scanners: bandit 1.8.0, semgrep 1.90.0</sub>

### Mutation testing

- visible tests catch 50% of 4 mutant(s) on changed lines
- hidden tests catch 75% of 4 mutant(s) on changed lines
<details><summary>1 surviving mutant(s): the tests do not catch these</summary>

- `src/export.py:14` replace + with -

</details>

### Risk 64 / 100 (route: medium)

| Factor | Points | Detail |
|---|---|---|
| blast\_radius | 12 / 25 | 3 callers |

Required approvers: `@acme/payments`

### Related incidents

- INC-7: CSV export timeout (https://wiki.example/INC-7) — matched `export_orders`

<details><summary>Cost $0.1550</summary>

| Role | Model | Input tokens | Of which cached | Output tokens | Cost |
|---|---|---|---|---|---|
| reviewer\_a | model-a | 2000 | 0 | 400 | $0.1500 |
| summary | model-s | 1000 | 0 | 200 | $0.0050 |


</details>

<sub>Run `run-1` · [event log](https://attestmr.example/runs/run-1) · AttestMR never merges.</sub>
