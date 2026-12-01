import { execFile } from "node:child_process";
import * as path from "node:path";

import * as vscode from "vscode";

import { type Backend, CliBackend, type Exec, ServerBackend } from "./backend";

const TOKEN_KEY = "proofgate.serverToken";

/** execFile, never a shell: arguments reach proofgate exactly as given. */
export const exec: Exec = (file, args, cwd) =>
  new Promise((resolve) => {
    execFile(file, args, { cwd, maxBuffer: 64 * 1024 * 1024, windowsHide: true }, (err, stdout, stderr) => {
      const code = err === null ? 0 : typeof err.code === "number" ? err.code : 1;
      resolve({ code, stdout, stderr: err !== null && stderr === "" ? err.message : stderr });
    });
  });

function workspaceRoot(): string {
  const folder = vscode.workspace.workspaceFolders?.[0];
  if (folder === undefined) {
    throw new Error("Open the repository folder first.");
  }
  return folder.uri.fsPath;
}

export async function makeBackend(context: vscode.ExtensionContext): Promise<Backend> {
  const cfg = vscode.workspace.getConfiguration("proofgate");
  const root = workspaceRoot();
  const cli = new CliBackend(exec, cfg.get<string>("cliPath", "proofgate"), root, path.resolve(root, cfg.get<string>("configPath", "proofgate.toml")));
  const server = cfg.get<string>("serverUrl", "").trim();
  if (server === "") {
    return cli;
  }
  const token = await context.secrets.get(TOKEN_KEY);
  const fetchFn = async (url: string, init: { headers: Record<string, string> }) => fetch(url, init);
  return new ServerBackend(server, token, fetchFn, cli);
}

export function errorMessage(e: unknown): string {
  return e instanceof Error ? e.message : String(e);
}

async function newRun(context: vscode.ExtensionContext): Promise<string | undefined> {
  const files = await vscode.window.showOpenDialog({
    canSelectMany: true,
    openLabel: "Start run",
    title: "Business documents",
    filters: { Documents: ["md", "txt", "pdf", "docx", "html", "htm"] },
  });
  if (files === undefined || files.length === 0) {
    return undefined;
  }
  const lang = await vscode.window.showQuickPick(
    [
      { label: "Detect automatically", value: "auto" },
      { label: "English", value: "en" },
      { label: "Bangla (বাংলা)", value: "bn", description: "bilingual spec" },
    ],
    { title: "Language of the documents" },
  );
  if (lang === undefined) {
    return undefined;
  }
  const backend = await makeBackend(context);
  const run = await vscode.window.withProgress(
    { location: vscode.ProgressLocation.Notification, title: "ProofGate: reading documents and extracting requirements…" },
    () => backend.ingest(files.map((f) => f.fsPath), lang.value),
  );
  await vscode.commands.executeCommand("proofgate.runStarted", run);
  void vscode.window.showInformationMessage(`ProofGate run ${run} started; review and approve its spec.`);
  return run;
}

export function activate(context: vscode.ExtensionContext): { makeBackend: () => Promise<Backend> } {
  const guarded =
    <A extends unknown[]>(fn: (...args: A) => Promise<unknown>) =>
    async (...args: A) => {
      try {
        return await fn(...args);
      } catch (e) {
        void vscode.window.showErrorMessage(`ProofGate: ${errorMessage(e)}`);
        return undefined;
      }
    };

  context.subscriptions.push(
    vscode.commands.registerCommand("proofgate.newRun", guarded(() => newRun(context))),
    // Views subscribe to this; on its own it does nothing.
    vscode.commands.registerCommand("proofgate.runStarted", () => undefined),
    vscode.commands.registerCommand(
      "proofgate.setToken",
      guarded(async () => {
        const token = await vscode.window.showInputBox({ title: "ProofGate server token", password: true, ignoreFocusOut: true, prompt: "Stored in the editor's secret storage, not in settings." });
        if (token !== undefined && token.trim() !== "") {
          await context.secrets.store(TOKEN_KEY, token.trim());
          void vscode.window.showInformationMessage("ProofGate token saved.");
        }
      }),
    ),
    vscode.commands.registerCommand(
      "proofgate.clearToken",
      guarded(async () => {
        await context.secrets.delete(TOKEN_KEY);
        void vscode.window.showInformationMessage("ProofGate token removed.");
      }),
    ),
  );
  return { makeBackend: () => makeBackend(context) };
}

export function deactivate(): void {
  // Everything is disposed through context.subscriptions.
}
