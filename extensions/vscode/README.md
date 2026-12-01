# AttestMR for VS Code

A thin client for [AttestMR](../../README.md): start runs from business
documents, review and approve specs, follow runs, read reports, and see
proven review findings as diagnostics. All pipeline work happens in the
`attestmr` CLI or a AttestMR server; the extension only calls them.

## Modes

- **Local**: calls the `attestmr` binary (`attestmr.cliPath`) in the
  workspace folder.
- **Team**: set `attestmr.serverUrl` to a `attestmr serve` instance and run
  **AttestMR: Set server token**. The token is kept in the editor's secret
  storage, never in settings. Reading runs, specs and reports goes through
  the server; approving, answering and proof runs need the CLI locally or a
  `/attestmr` comment on the merge request.

## Views

- **Runs** (AttestMR activity bar): recent runs with the status of each
  step, refreshed every `attestmr.pollSeconds` while visible.
- **Spec**: requirements with acceptance criteria, open questions you can
  answer inline, contradictions, and passages flagged as possible prompt
  injection (shown, never acted on), and SPEC.md itself as text. **Approve spec** calls the same path as
  `attestmr spec approve` and records you as the approver.

- **Report**: the merge request report for a run: status, blocking
  reasons, proven findings and questions. **Open** jumps to the finding;
  **Run proof locally** runs its proof through `attestmr proof run` in the
  sandbox, on the work branch and its base.
- **Diagnostics**: proven findings appear as errors and questions as
  warnings in the Problems view (**Show findings as problems** on a run).
  Findings whose path points outside the workspace are not shown.

## Security

Webviews load only the bundled script and stylesheet: the Content Security
Policy allows a nonce'd script and local styles, nothing remote. Spec and
report data reaches the page through `postMessage` and is rendered as text,
never as markup. The CLI is run without a shell, and run, requirement and
finding ids are checked before they become arguments.

## Commands

- **AttestMR: New run from documents** — pick documents and a language
  (auto, English, Bangla) to start a run.
- **AttestMR: Set server token** / **Clear server token**.

## Development

```sh
npm ci
npm run check-types && npm run lint && npm test
npm run pretest:integration && npx vscode-test   # downloads VS Code; needs a display (xvfb-run on CI)
```
