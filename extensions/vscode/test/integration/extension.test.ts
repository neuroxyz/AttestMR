import * as assert from "node:assert";
import * as fs from "node:fs";
import * as path from "node:path";

import * as vscode from "vscode";

const RUN = "0f8b3a6e-1c2d-4e5f-8a9b-0c1d2e3f4a5b";
const FAKE = path.resolve(__dirname, "../../../test/fixtures/fake-proofgate.js");

interface Api {
  makeBackend(): Promise<{ listRuns(): Promise<{ id: string }[]>; approve(id: string): Promise<string> }>;
}

async function api(): Promise<Api> {
  const ext = vscode.extensions.all.find((e) => (e.packageJSON as { name?: unknown }).name === "proofgate");
  assert.ok(ext, "extension is installed in the test instance");
  return (await ext.activate()) as Api;
}

function calls(): string[][] {
  const log = process.env.PROOFGATE_FAKE_LOG;
  if (log === undefined || !fs.existsSync(log)) {
    return [];
  }
  return fs.readFileSync(log, "utf8").trim().split("\n").filter(Boolean).map((l) => JSON.parse(l) as string[]);
}

suite("ProofGate extension", () => {
  suiteSetup(async () => {
    await vscode.workspace.getConfiguration("proofgate").update("cliPath", FAKE, vscode.ConfigurationTarget.Workspace);
  });

  test("activates and talks to the CLI in local mode", async () => {
    const backend = await (await api()).makeBackend();
    const runs = await backend.listRuns();
    assert.deepStrictEqual(runs.map((r) => r.id), [RUN]);
    assert.ok(calls().some((c) => c.includes("list") && c.includes("--json")));
  });

  test("approving a spec goes through the CLI approval path", async () => {
    const backend = await (await api()).makeBackend();
    assert.match(await backend.approve(RUN), /approved by/);
    assert.ok(calls().some((c) => c.join(" ").includes(`spec approve ${RUN}`)));
  });

  test("opening a spec reads it from the CLI as JSON and as SPEC.md", async () => {
    await (await api()).makeBackend();
    await vscode.commands.executeCommand("proofgate.openSpec", RUN);
    const reads = calls().filter((c) => c.join(" ").includes(`spec show ${RUN}`));
    assert.ok(reads.some((c) => c.includes("--json")), "structured spec");
    assert.ok(reads.some((c) => !c.includes("--json")), "SPEC.md");
  });

  test("the runs view is contributed", async () => {
    await vscode.commands.executeCommand("workbench.view.extension.proofgate");
    await vscode.commands.executeCommand("proofgate.refreshRuns");
  });

  test("findings become diagnostics, and paths outside the workspace are dropped", async () => {
    await (await api()).makeBackend();
    const n = await vscode.commands.executeCommand<number>("proofgate.showFindings", RUN);
    assert.strictEqual(n, 2);
    const root = vscode.workspace.workspaceFolders?.[0]?.uri;
    assert.ok(root);
    const diags = vscode.languages.getDiagnostics(vscode.Uri.joinPath(root, "src", "app.py"));
    assert.deepStrictEqual(
      diags.map((d) => [d.code, d.range.start.line, d.severity, d.source]),
      [
        ["RF-1", 1, vscode.DiagnosticSeverity.Error, "ProofGate"],
        ["RF-2", 0, vscode.DiagnosticSeverity.Warning, "ProofGate"],
      ],
    );
    const outside = vscode.languages.getDiagnostics().filter(([uri]) => uri.fsPath.endsWith("outside.py"));
    assert.strictEqual(outside.length, 0);
    await vscode.commands.executeCommand("proofgate.clearFindings");
    assert.strictEqual(vscode.languages.getDiagnostics(vscode.Uri.joinPath(root, "src", "app.py")).length, 0);
  });

  test("the report view reads the report as JSON", async () => {
    await vscode.commands.executeCommand("proofgate.openReport", RUN);
    assert.ok(calls().some((c) => c.join(" ").includes(`report ${RUN} --json`)));
  });
});

