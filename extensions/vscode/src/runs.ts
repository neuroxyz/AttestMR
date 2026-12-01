// The runs tree: recent runs, each with its steps. Refreshed on a timer
// while visible, and on demand.

import * as vscode from "vscode";

import type { Backend } from "./backend";
import type { RunSummary, StepInfo } from "./types";

type Node = { kind: "run"; run: RunSummary } | { kind: "step"; run: string; step: StepInfo } | { kind: "message"; text: string };

const STATUS_ICON: Record<string, string> = {
  completed: "pass",
  running: "sync~spin",
  pending: "circle-outline",
  waiting_for_human: "person",
  failed: "error",
  budget_exceeded: "warning",
  skipped: "debug-step-over",
  cancelled: "circle-slash",
};

function icon(status: string): vscode.ThemeIcon {
  return new vscode.ThemeIcon(STATUS_ICON[status] ?? "circle-outline");
}

export function label(status: string): string {
  return status.replace(/_/g, " ");
}

export class RunsProvider implements vscode.TreeDataProvider<Node> {
  private readonly changed = new vscode.EventEmitter<Node | undefined>();
  readonly onDidChangeTreeData = this.changed.event;

  constructor(private readonly backend: () => Promise<Backend>) {}

  refresh(): void {
    this.changed.fire(undefined);
  }

  getTreeItem(n: Node): vscode.TreeItem {
    switch (n.kind) {
      case "run": {
        const item = new vscode.TreeItem(n.run.id.slice(0, 8), vscode.TreeItemCollapsibleState.Collapsed);
        item.id = n.run.id;
        item.description = `${label(n.run.status)} · ${n.run.createdAt.slice(0, 16).replace("T", " ")}`;
        item.tooltip = n.run.id;
        item.iconPath = icon(n.run.status);
        item.contextValue = "run";
        item.command = { command: "proofgate.openSpec", title: "Open spec", arguments: [n.run.id] };
        return item;
      }
      case "step": {
        const item = new vscode.TreeItem(label(n.step.kind), vscode.TreeItemCollapsibleState.None);
        item.id = `${n.run}/${n.step.kind}`;
        item.description = label(n.step.status) + (n.step.attempts > 1 ? ` · attempt ${n.step.attempts}` : "");
        item.tooltip = n.step.error ?? undefined;
        item.iconPath = icon(n.step.status);
        return item;
      }
      case "message":
        return new vscode.TreeItem(n.text, vscode.TreeItemCollapsibleState.None);
    }
  }

  async getChildren(n?: Node): Promise<Node[]> {
    try {
      const b = await this.backend();
      if (n === undefined) {
        const runs = await b.listRuns();
        // An empty tree shows the welcome view with "New run from documents".
        return runs.map((run) => ({ kind: "run", run }));
      }
      if (n.kind === "run") {
        const detail = await b.run(n.run.id);
        return detail.steps.map((step) => ({ kind: "step", run: n.run.id, step }));
      }
      return [];
    } catch (e) {
      return [{ kind: "message", text: e instanceof Error ? e.message : String(e) }];
    }
  }
}

/** Polls while the view is visible, at the configured interval. */
export function poll(view: vscode.TreeView<unknown>, provider: RunsProvider): vscode.Disposable {
  let timer: NodeJS.Timeout | undefined;
  const restart = () => {
    if (timer !== undefined) {
      clearInterval(timer);
      timer = undefined;
    }
    if (view.visible) {
      const secs = Math.max(2, vscode.workspace.getConfiguration("proofgate").get<number>("pollSeconds", 10));
      timer = setInterval(() => {
        provider.refresh();
      }, secs * 1000);
    }
  };
  restart();
  const subs = [
    view.onDidChangeVisibility(restart),
    vscode.workspace.onDidChangeConfiguration((e) => {
      if (e.affectsConfiguration("proofgate")) {
        provider.refresh();
        restart();
      }
    }),
  ];
  return new vscode.Disposable(() => {
    if (timer !== undefined) {
      clearInterval(timer);
    }
    subs.forEach((s) => {
      s.dispose();
    });
  });
}
