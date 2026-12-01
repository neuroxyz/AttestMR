# Editor extension

The VS Code extension (also for VS Code-compatible editors through Open VSX)
is a thin client. It calls the `attestmr` CLI on your machine, or a team's
`attestmr serve` instance.

- **New run from documents**: pick documents and a language.
- **Runs** view: runs and the status of each step.
- **Spec** view: requirements and open questions (answer inline),
  contradictions, flagged content, and SPEC.md as text. **Approve spec** records you as the
  approver.
- **Report** view: open a finding's file at its line, or **Run proof
  locally** in the sandbox.
- **Diagnostics**: proven findings show as errors and questions as
  warnings.

The server token is kept in the editor's secret storage. Webviews load
only bundled files, under a strict Content Security Policy. All data is
rendered as text.
