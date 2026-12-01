# Learning from verdicts

After merge requests are reviewed, AttestMR records what happened to each
comment it posted.

| Verdict | When |
|---|---|
| ACCEPTED | The code at the location changed in a later commit, or someone wrote `/attestmr accept <id>`. |
| DISMISSED | `/attestmr dismiss <id> <reason>`, or a thumbs-down reaction. |
| IGNORED | No action before the merge request was merged or closed. |

`attestmr learn sync` updates verdicts; the webhook server also runs it
when a merge request closes. From the verdicts, AttestMR computes:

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
