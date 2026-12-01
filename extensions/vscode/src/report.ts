// The report view and the diagnostics built from it.

import * as path from "node:path";

import * as vscode from "vscode";

import type { Backend } from "./backend";
import { safeRelative, toDiagnostics } from "./diagnostics";
import { type Incoming, Panel, text } from "./panel";
import type { Finding, ReportView } from "./types";

/** Resolves a finding's path inside the workspace, or refuses. */
export function workspaceFile(root: string, findingPath: string): vscode.Uri | undefined {
  const rel = safeRelative(findingPath);
  if (rel === null) {
    return undefined;
  }
  const full = path.resolve(root, rel);
  const inside = path.relative(root, full);
  return inside.startsWith("..") || path.isAbsolute(inside) ? undefined : vscode.Uri.file(full);
}

export function applyDiagnostics(collection: vscode.DiagnosticCollection, root: string, findings: Finding[]): number {
  collection.clear();
  const byFile = new Map<string, vscode.Diagnostic[]>();
  for (const d of toDiagnostics(findings)) {
    const uri = workspaceFile(root, d.path);
    if (uri === undefined) {
      continue;
    }
    const diag = new vscode.Diagnostic(
      new vscode.Range(d.line, 0, d.line, Number.MAX_SAFE_INTEGER),
      d.message,
      d.severity === "error" ? vscode.DiagnosticSeverity.Error : vscode.DiagnosticSeverity.Warning,
    );
    diag.source = "ProofGate";
    diag.code = d.code;
    const list = byFile.get(uri.toString()) ?? [];
    list.push(diag);
    byFile.set(uri.toString(), list);
  }
  for (const [uri, diags] of byFile) {
    collection.set(vscode.Uri.parse(uri), diags);
  }
  return [...byFile.values()].reduce((n, l) => n + l.length, 0);
}

async function openAt(root: string, f: Finding): Promise<void> {
  const uri = workspaceFile(root, f.path);
  if (uri === undefined) {
    throw new Error(`${f.id} points outside the workspace (${f.path}); not opened`);
  }
  const line = Math.max(0, f.line - 1);
  await vscode.window.showTextDocument(uri, { selection: new vscode.Range(line, 0, line, 0), preview: true });
}

export async function openReport(
  context: vscode.ExtensionContext,
  makeBackend: () => Promise<Backend>,
  run: string,
  root: string,
  diagnostics: vscode.DiagnosticCollection,
): Promise<Panel> {
  const panel = Panel.show(context, "report", run, `Report ${run.slice(0, 8)}`);
  let current: ReportView | undefined;
  const load = async () => {
    try {
      current = await (await makeBackend()).report(run);
      applyDiagnostics(diagnostics, root, current.findings);
      await panel.post({ type: "report", run, report: current });
    } catch (e) {
      await panel.post({ type: "error", message: e instanceof Error ? e.message : String(e) });
    }
  };
  panel.onMessage(async (m: Incoming) => {
    const finding = current?.findings.find((f) => f.id === text(m, "finding"));
    try {
      switch (m.type) {
        case "ready":
        case "refresh":
          await load();
          return;
        case "open":
          if (finding !== undefined) {
            await openAt(root, finding);
          }
          return;
        case "proof": {
          if (finding === undefined) {
            return;
          }
          const backend = await makeBackend();
          const result = await vscode.window.withProgress(
            { location: vscode.ProgressLocation.Notification, title: `ProofGate: running the proof for ${finding.id} in the sandbox…` },
            () => backend.runProof(run, finding.id),
          );
          await panel.post({ type: "proof", result });
          return;
        }
        default:
          return;
      }
    } catch (e) {
      await panel.post({ type: "error", message: e instanceof Error ? e.message : String(e) });
    }
  });
  await load();
  return panel;
}
