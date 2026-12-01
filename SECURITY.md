# Security policy

ProofGate runs untrusted code and reads untrusted documents by design, so we take reports seriously.

## Reporting a vulnerability

Please do not open a public issue. Use GitHub's private vulnerability reporting ("Report a vulnerability" on the Security tab of the repository). Include the version or commit, a description of the impact, and steps to reproduce.

We aim to acknowledge reports within 3 working days and to agree on a disclosure timeline with you.

## Supported versions

ProofGate has not had a release yet. Until 1.0, only the latest release receives security fixes.

## In scope

Of particular interest:

- Escapes from the sandbox, or network access from a step that should have none.
- Content in documents, repositories, issues or model output that makes ProofGate act on it as instructions.
- Any path by which ProofGate merges a change, or marks one ready while blocking findings remain.
- Secrets appearing in logs, reviewer prompts, reports or events.
- Hidden acceptance tests becoming readable by the coding worker.
- Webhook signature or token verification bypasses.
