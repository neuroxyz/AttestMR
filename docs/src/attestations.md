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
