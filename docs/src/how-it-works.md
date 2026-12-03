# How it works

![AttestMR pipeline](assets/pipeline.svg)

A run is a state machine stored in SQLite (default) or Postgres.
- **Persistence.** Each step's start, end and output are written as events
  in an append-only log, so a run can be resumed after a crash with
  `attestmr run resume`. Every step is safe to repeat.
- **Waiting for a person.** Steps that need a person, such as spec
  approval, park the run until a decision arrives from the command line,
  the editor or a merge request comment.
- **Budgets.** Budgets per run and per step stop a run cleanly when they
  are reached.
- **Reports.** They are rebuilt from the event log, so every number in them
  can be traced to the call or test run that produced it.

The steps, in order, are described in [Pipeline steps](steps.md), and the
components behind them in [Architecture](architecture.md).
