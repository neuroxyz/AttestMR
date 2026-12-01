# ProofGate for VS Code

A thin client for [ProofGate](../../README.md): start runs from business
documents, review and approve specs, follow runs, read reports, and see
proven review findings as diagnostics. All pipeline work happens in the
`proofgate` CLI or a ProofGate server; the extension only calls them.

## Modes

- **Local**: calls the `proofgate` binary (`proofgate.cliPath`) in the
  workspace folder.
- **Team**: set `proofgate.serverUrl` to a `proofgate serve` instance and run
  **ProofGate: Set server token**. The token is kept in the editor's secret
  storage, never in settings. Reading runs, specs and reports goes through
  the server; approving, answering and proof runs need the CLI locally or a
  `/proofgate` comment on the merge request.

## Views

- **Runs** (ProofGate activity bar): recent runs with the status of each
  step, refreshed every `proofgate.pollSeconds` while visible.
- **Spec**: requirements with acceptance criteria, open questions you can
  answer inline, contradictions, and passages flagged as possible prompt
  injection (shown, never acted on). **Approve spec** calls the same path as
  `proofgate spec approve` and records you as the approver.

## Commands

- **ProofGate: New run from documents** — pick documents and a language
  (auto, English, Bangla) to start a run.
- **ProofGate: Set server token** / **Clear server token**.

## Development

```sh
npm ci
npm run check-types && npm run lint && npm test
npm run pretest:integration && npx vscode-test   # downloads VS Code; needs a display (xvfb-run on CI)
```
