# Learning from verdicts

After merge requests are reviewed, AttestMR records what happened to each
comment it posted.

| Verdict | When |
|---|---|
| ACCEPTED | `/attestmr accept <id>`. The comment's thread was resolved after a change. The code at the location changed in a later commit. |
| DISMISSED | `/attestmr dismiss <id> <reason>`. A thumbs-down reaction. The thread was resolved without a change. |
| IGNORED | No action before the merge request was merged or closed. |

When signals conflict, an explicit command wins, then a reaction, then a
resolved thread, then a code change.

`attestmr learn sync` updates verdicts on demand. `attestmr serve` also
runs it when a merge request closes, and every hour
(`--learn-every-minutes`, 0 to turn it off). From the verdicts, AttestMR computes:

- **Precision** per category, tier and model: accepted divided by accepted
  plus dismissed, with a 95% Wilson interval. Cells with fewer than
  `min_verdicts` decided verdicts are ignored.
- **Muting.** A category whose unproven (AGREED) questions have a precision
  upper bound below `mute_upper_bound` stops getting inline comments. Its
  questions are still listed in the report. PROVEN findings are never
  muted.
- **Reviewer preference.** For single-reviewer medium-risk routes, AttestMR
  uses the reviewer whose model is clearly more precise on the repository.
- **Conventions.** Recurring dismissal reasons, such as "we allow broad
  except in CLI entry points", become proposals. Reviewers see them only
  after a person approves them with `attestmr conventions review`.

Every policy change is logged as an event and shown in the report footer.
`attestmr stats` prints:
- precision;
- findings per merge request;
- proof rate;
- false-positive rate;
- time to ready;
- cost per merge request.

`attestmr stats --html stats.html` writes the same as a static page.

## Canary bugs: how good are the reviewers here?

```toml
[policy.review]
canary_rate = 0.1   # one run in ten
```

On the chosen runs, after the real review, AttestMR plants one known bug
(an off-by-one, a wrong boundary, swapped arguments, a removed null check or
wrong error handling) in a function the change touched, and reviews that
copy the same way, with proofs. If a finding points at the planted lines,
the canary counts as caught. The bug lives only in a git commit object and
a scratch checkout: no branch moves, nothing is posted, and the real
review's result is unaffected. Each canary costs one more review.

`attestmr stats` then reports the reviewers' catch rate on this code base,
per kind of bug:

```
Canary bugs: the reviewers caught 17 of 20 planted bugs (85%): missing_null_check 4/4, off_by_one 5/6, ...
```
