# Signed attestations

For audits, licence questions and rules about AI-written code, AttestMR can
sign a record of each run: which coding agent and models wrote and reviewed
the change (with tokens and cost per role), which checks ran and what they
found, who approved the spec, who approved the merge request, and the
report's verdict.

```sh
attestmr attest keygen                     # once; keep the private key in a secret store
export ATTESTMR_SIGNING_KEY=...
attestmr attest create <run> --out run.intoto.json
attestmr attest verify run.intoto.json --public-key <public key>
```

The record is an [in-toto](https://in-toto.io) Statement (v1) whose subject
is the work branch's head commit, with predicate type
`https://github.com/neuroxyz/AttestMR/attestation/review/v1`, wrapped in a
DSSE envelope signed with Ed25519. That is the format SLSA provenance and
Sigstore tooling use, so the record can be stored next to build provenance
and checked with any DSSE verifier. Changing any byte of the statement
breaks the signature.

Merge request approvals are recorded when `attestmr serve` receives the
forge's approval webhook.

## Team policy as code

Write the team's own rules next to the rest of the configuration:

```toml
[[policy.rules]]
name = "payments changes need two senior approvals"
paths = ["src/payments/**"]
approvals = 2
approvers = ["@alice", "@bob", "@carol"]

[[policy.rules]]
name = "no new dependency without an approved licence"
new_dependency = true
licenses = ["MIT", "Apache-2.0", "BSD-3-Clause"]

[[policy.rules]]
name = "migrations need a rollback plan"
migrations = true
rollback = true
```

A rule applies when a changed file matches `paths`, when the change adds a
dependency (`new_dependency`), or when it touches migrations
(`migrations`). The report lists each applying rule as passing, pending
(approvals not in yet) or failing; a failing rule blocks the merge request.
`rollback` fails on an irreversible migration, and on a down script that
fails or loses data when migrations are proven on a database.

## Audit evidence

```sh
attestmr evidence <run> --out evidence/
```

writes `evidence.json` and `evidence.md` (who approved the spec and the
merge request, who wrote the code, every check and its status, each policy
rule's outcome, and the full report) and, when `ATTESTMR_SIGNING_KEY` is
set, `attestation.intoto.json`. The pack names the change-management
controls it supports (ISO/IEC 27001:2022 A.8.32, A.8.25, A.8.29; SOC 2
CC8.1) as pointers for an auditor; it is evidence, not a certification.
