// One webview panel per (kind, run). The page is a fixed shell; data goes
// in with postMessage, and messages coming back are validated before use.

import * as vscode from "vscode";

import { nonce, shell } from "./html";

export type Incoming = Record<string, unknown> & { type: string };

export class Panel {
  private static readonly open = new Map<string, Panel>();
  readonly panel: vscode.WebviewPanel;
  private handler: ((m: Incoming) => Promise<void>) | undefined;

  private constructor(context: vscode.ExtensionContext, key: string, script: string, title: string) {
    const media = vscode.Uri.joinPath(context.extensionUri, "dist", "media");
    const styles = vscode.Uri.joinPath(context.extensionUri, "media");
    this.panel = vscode.window.createWebviewPanel(`proofgate.${script}`, title, vscode.ViewColumn.Active, {
      enableScripts: true,
      // Only the bundled script and stylesheet can load; nothing from the workspace or the network.
      localResourceRoots: [media, styles],
      enableCommandUris: false,
    });
    const w = this.panel.webview;
    w.html = shell({
      title,
      cspSource: w.cspSource,
      nonce: nonce(),
      scriptUri: w.asWebviewUri(vscode.Uri.joinPath(media, `${script}.js`)).toString(),
      styleUri: w.asWebviewUri(vscode.Uri.joinPath(styles, "style.css")).toString(),
    });
    w.onDidReceiveMessage(async (m: unknown) => {
      if (typeof m !== "object" || m === null || typeof (m as { type?: unknown }).type !== "string" || this.handler === undefined) {
        return;
      }
      await this.handler(m as Incoming);
    });
    this.panel.onDidDispose(() => Panel.open.delete(key));
    Panel.open.set(key, this);
  }

  static show(context: vscode.ExtensionContext, script: string, run: string, title: string): Panel {
    const key = `${script}:${run}`;
    const existing = Panel.open.get(key);
    if (existing !== undefined) {
      existing.panel.reveal();
      return existing;
    }
    return new Panel(context, key, script, title);
  }

  static find(script: string, run: string): Panel | undefined {
    return Panel.open.get(`${script}:${run}`);
  }

  onMessage(handler: (m: Incoming) => Promise<void>): void {
    this.handler = handler;
  }

  post(message: Record<string, unknown>): Thenable<boolean> {
    return this.panel.webview.postMessage(message);
  }
}

export function text(m: Incoming, key: string): string {
  const v = m[key];
  return typeof v === "string" ? v : "";
}
