# AttestMR

AttestMR turns business documents into merge requests that arrive already
tested, security-checked and blind-reviewed, and every review comment comes
with executable proof.

It drives coding agents you already use, inside a sandbox, and checks their
work:
- with acceptance tests the agent never sees;
- with a detector for tests that were deleted or weakened;
- with security scanners and mutation testing;
- with a blind review by two models in which a blocking comment needs a
  failing test behind it.

The result is a draft merge request with a report. People merge; AttestMR
never does.

![AttestMR pipeline](assets/pipeline.svg)

Where to start:
- [What makes AttestMR different](why-attestmr.md): evidence instead of
  opinions, and an exam the agent cannot see.
- [Getting started](getting-started.md), then
  [Use cases](use-cases.md) for the commands behind each way of using it.
- [Architecture](architecture.md): the crates, the sandbox and the trust
  boundaries.

The rest of the book covers each pipeline step, setup for languages,
services and forges, security, and every option in `attestmr.toml`.
