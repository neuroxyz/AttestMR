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

## After merge: incidents

Verdicts on posted findings say how precise the reviews are; they cannot
say what was missed. Incidents can:

```sh
# From Sentry: unresolved issues of the last two weeks.
SENTRY_TOKEN=... attestmr incidents sentry --org acme --project billing

# From anything else (an alert, a log search, a postmortem):
attestmr incidents add --id INC-142 --title "Double charge" --at src/billing/charge.py:88
```

Each failing frame's line is blamed to the commit that last changed it, and
that commit to the AttestMR run whose branch contained it. If that run had a
review, cheating or security finding within three lines, the incident counts
as flagged; otherwise as a miss. `attestmr stats` then reports, for example:

```
Incidents: 1 of the 3 merge requests later linked to a production incident had been flagged by AttestMR; 2 were missed.
```

Sentry paths are matched to repository files by suffix, and only
application frames are used. Prometheus and log tools have no stack frames;
call `incidents add` from an alert that knows the file and line.
