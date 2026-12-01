// The spec view: requirements, open questions (answered inline),
// contradictions and flagged content, with an Approve button that calls the
// same approval path as `proofgate spec approve`.

import * as vscode from "vscode";

import type { Backend } from "./backend";
import { type Incoming, Panel, text } from "./panel";

async function load(panel: Panel, backend: Backend, run: string): Promise<void> {
  try {
    await panel.post({ type: "spec", run, mode: backend.mode, spec: await backend.spec(run) });
  } catch (e) {
    await panel.post({ type: "error", message: e instanceof Error ? e.message : String(e) });
  }
}

export async function openSpec(context: vscode.ExtensionContext, makeBackend: () => Promise<Backend>, run: string, onChange: () => void): Promise<Panel> {
  const panel = Panel.show(context, "spec", run, `Spec ${run.slice(0, 8)}`);
  panel.onMessage(async (m: Incoming) => {
    const backend = await makeBackend();
    try {
      switch (m.type) {
        case "ready":
        case "refresh":
          break;
        case "answer": {
          const out = await backend.answer(run, text(m, "requirement"), text(m, "question"), text(m, "text"));
          await panel.post({ type: "notice", message: out });
          break;
        }
        case "approve": {
          const ok = await vscode.window.showWarningMessage(
            "Approve and freeze this spec? Hidden acceptance tests and coding start from it.",
            { modal: true },
            "Approve",
          );
          if (ok !== "Approve") {
            return;
          }
          const out = await backend.approve(run);
          await panel.post({ type: "notice", message: out });
          onChange();
          break;
        }
        default:
          return;
      }
    } catch (e) {
      await panel.post({ type: "error", message: e instanceof Error ? e.message : String(e) });
    }
    await load(panel, backend, run);
  });
  await load(panel, await makeBackend(), run);
  return panel;
}
