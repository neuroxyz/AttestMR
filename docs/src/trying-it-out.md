# Trying it out: backtest and shadow mode

Before AttestMR blocks anything, see how it does on your own repository.

## Backtest on past changes

```sh
attestmr backtest --branch main --last 100
```

This replays the model-free checks (test cheating, reviewer manipulation)
on the last 100 changes merged into `main`, then looks at what happened
afterwards. A change "needed a fix" when a later fix or revert changed lines
it introduced: the fix commit's changed lines are blamed on the version
before it, so the attribution comes from history, not a guess. Changes to
documentation are not counted. `--window-days` (default 90) bounds how much
later a fix may come.

The summary shows how many changes later needed a fix, how many of those
the checks flagged, and how many flags had no later fix (false alarms, or
problems nobody fixed yet). Each change is listed with its blocking
findings and its later fixes; `--json` gives the same data for tooling.

The backtest covers the deterministic checks only. Reviews with executable
proofs and hidden acceptance tests need a spec and models, so they start
with real runs. Past changes have no spec, so every CI or lint
configuration edit counts as unrequested in a backtest.

## Shadow mode

```toml
[policy]
shadow = true
```

AttestMR then runs everything as usual but blocks nothing:

- the merge request is opened as a draft with the full report, under a
  banner that says it is in shadow mode and whether it would have blocked;
- no inline comments are posted;
- the commit status passes, with "shadow: would block: ..." or
  "shadow: would pass" as its description;
- the merge request is never marked ready by AttestMR.

The reports stay on the team page (`attestmr serve`) and in the run
history, so after a few weeks the team can compare AttestMR's verdicts with
its own before turning shadow mode off.
