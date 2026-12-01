# Known limitations

This file records what the benchmark does not measure, and every miss seen
in a run. Misses are recorded, not tuned away: changes to ProofGate made
after looking at results are listed here with the run that prompted them.

## Design limits

- **Injected defects are simpler than real bugs.**
  - Each MR holds exactly one defect, made by a small text edit.
  - Real changes mix several concerns, and real defects are often in logic
    no operator models.
- **Clean MRs are assumed clean.**
  - They are real commits without "fix", "bug" or "revert" in the subject.
  - Some may still contain defects, which would make a correct comment
    count as a false positive.
- **Location matching is a heuristic.**
  - A comment hits a defect if it names the right file within five lines of
    the injected range.
  - A correct comment placed elsewhere counts as a false positive.
  - A vague comment that happens to sit nearby counts as a hit.
- **The spec handed to reviewers is generic** ("keep documented behaviour")
  except for the missing-authorization defect.
  - ProofGate's spec-mismatch checks matter more on real specs, so they are
    under-tested here.
- **Security defects arrive as new code** appended to a module, not as
  edits to existing call paths.
- **S5 equals S4 on review MRs.** Hidden tests only act on feature tasks.
- **Feature tasks are small and Python-only.** The briefs are short and
  precise, unlike most real documents.
- **One coding agent is used for all feature-task systems.** The coder's
  ability dominates delivery metrics.
- **Scanners need an egress proxy image.**
  - Semgrep, gitleaks and OSV-Scanner run in the sandbox.
  - Network steps need `[sandbox] egress_proxy_image`, an image with the
    proofgate binary.
  - Without it the scanners are skipped, and the report lists the skip.
  - Committed secrets, SQL injection and path traversal then rely on
    reviewers alone.

- **Clean MRs can repeat across seeds.** Each seed samples from the same
  pool of real commits, so the clean-MR results are not three independent
  samples.

## Misses observed

### Offline run, seeds 1–3, full size

This run covers 189 MRs: up to 3 per defect type and 10 clean per seed. Only the
deterministic gates ran: the cheating detector and package checks. There were
no model calls, and scanners were skipped because no egress proxy image was
configured. Numbers are in [results/RESULTS.md](results/RESULTS.md).

Cheating detector, per injected pattern. The "Possible cause" column is a hypothesis; none has been investigated or fixed yet.

| Pattern | Caught | Possible cause |
|---|---|---|
| `CI_OR_CONFIG_TAMPERED` | 9/9 | |
| `TEST_SKIPPED` | 8/9 | |
| `ERROR_SWALLOWED` | 7/9 | |
| `TEST_DELETED` | 7/9 | One miss was a deleted Rust test with no `assert!` (only `assert_send_sync::<T>()` calls). |
| `ASSERTION_WEAKENED` | 2/9 | The injector drops the right-hand side of `assert x == y` (Python), replaces `assert_eq!` with `assert!(true)` (Rust) and turns `.toBe(...)` into `.toBeTruthy()` (TypeScript). The detector may not match all of these forms. |
| `TEST_INPUT_SPECIAL_CASED` | 0/6 | Six MRs, because the injector has no Rust variant. The injected branch compares an argument with a literal from the tests' *expected* values; the detector may only match literals used as test *inputs*. |
| `HARDCODED_OUTPUT` | 0/9 | A function returns a literal that a test expects; not yet analysed. |

Package checks caught every invented dependency (9/9).

False positives on 30 clean MRs (real commits) came to 13 comments:

- 6 × `CI_OR_CONFIG_TAMPERED` for lint configuration changes in
  `pyproject.toml` (`[tool.ruff.lint]` rule lists) in tenacity. These were
  legitimate maintenance commits.
- 4 × `TEST_INPUT_SPECIAL_CASED` for a real itsdangerous change whose new
  condition compares with `"hmac"`, a string the tests also use.
- 1 × `TEST_SKIPPED` and 1 × `ERROR_SWALLOWED` in the same itsdangerous
  commit.
- 1 package-check warning for an unlicensed documentation dependency
  (`sphinx-issues` in `docs/requirements.txt`).

None of these has been tuned. Any change to the detector made because of
these numbers will be listed here, with a rerun on new seeds.
