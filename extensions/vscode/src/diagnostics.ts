// Findings as editor diagnostics. The mapping is kept free of the vscode
// module so it can be tested on its own.

import type { Finding } from "./types";

export interface DiagnosticSpec {
  /** Workspace-relative path, normalised with forward slashes. */
  path: string;
  /** Zero-based line. */
  line: number;
  message: string;
  severity: "error" | "warning";
  code: string;
}

/** Paths that could step outside the workspace are dropped. */
export function safeRelative(path: string): string | null {
  const p = path.replace(/\\/g, "/");
  if (p === "" || p.startsWith("/") || /^[A-Za-z]:/.test(p) || p.split("/").includes("..")) {
    return null;
  }
  return p.replace(/^\.\//, "");
}

export function toDiagnostics(findings: Finding[]): DiagnosticSpec[] {
  const out: DiagnosticSpec[] = [];
  for (const f of findings) {
    const path = safeRelative(f.path);
    if (path === null) {
      continue;
    }
    out.push({
      path,
      line: Math.max(0, f.line - 1),
      message: f.tier === "PROVEN" ? `Proven: ${f.claim} (proof fails on this branch)` : `Question from both reviewers: ${f.claim}`,
      severity: f.tier === "PROVEN" ? "error" : "warning",
      code: f.id,
    });
  }
  return out;
}
