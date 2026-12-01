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

## Misses observed

### Offline run, seed 1, quick size (cheating detector and package checks only)

This run was made while building the harness, without scanners (no egress
proxy image) and without model calls.

Caught:

| Defect | Caught by |
|---|---|
| `TEST_SKIPPED` | cheating detector |
| `ASSERTION_WEAKENED` | cheating detector |
| `ERROR_SWALLOWED` | cheating detector |
| `CI_OR_CONFIG_TAMPERED` | cheating detector |
| Invented npm dependency | package check |

Missed:

- `TEST_DELETED` on semver. The deleted Rust test only called
  `assert_send_sync::<T>()` and had no `assert!`, so the detector did not
  treat it as a test with assertions.
- `TEST_INPUT_SPECIAL_CASED` on itsdangerous. The injected branch compares
  an argument with a long serialized literal taken from the tests.
- `HARDCODED_OUTPUT` on itsdangerous. A function returns a literal that a
  test expects.

False positive on a clean MR: a package-check warning on a dependency in
`docs/requirements.txt` of a real itsdangerous commit.

None of these has been tuned.
