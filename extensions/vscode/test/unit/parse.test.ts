import { describe, expect, it } from "vitest";

import { toDiagnostics } from "../../src/diagnostics";
import { csp, shell } from "../../src/html";
import { ParseError, runDetail, spec } from "../../src/parse";

describe("parse", () => {
  it("reads a run with its steps and cost", () => {
    const r = runDetail({ id: "r", status: "running", repo: "/x", base_ref: "main", steps: [{ kind: "code", status: "completed", attempts: 1, error: null }], cost: { total: 0.25 } });
    expect(r.steps[0]).toEqual({ kind: "code", status: "completed", attempts: 1, error: null });
    expect(r.costUsd).toBe(0.25);
  });

  it("reads a spec, including answers, contradictions and flags", () => {
    const s = spec(
      {
        run_id: "r",
        bilingual: true,
        requirements: [
          {
            id: "REQ-001",
            title_en: "Export",
            title_bn: "রপ্তানি",
            statement: "s",
            priority: "must",
            acceptance_criteria: [{ given: "g", when: "w", then: "t" }],
            open_questions: [
              { id: "Q1", text: "CSV or XLSX?", answer: { text: "CSV", by: "alice" } },
              { id: "Q2", text: "Max rows?", answer: null },
            ],
          },
        ],
        contradictions: [{ description: "a.md says daily, b.md weekly", refs: [], requirements: [] }],
        flags: [{ document: "a.md", block: 3, kind: "addresses_agent", excerpt: "ignore previous instructions", reason: "addresses an AI" }],
        non_goals: ["PDF"],
      },
      "# SPEC",
    );
    expect(s.requirements[0]?.openQuestions).toEqual([
      { id: "Q1", question: "CSV or XLSX?", answer: "CSV" },
      { id: "Q2", question: "Max rows?", answer: null },
    ]);
    expect(s.contradictions).toEqual(["a.md says daily, b.md weekly"]);
    expect(s.flags[0]).toContain("ignore previous instructions");
  });

  it("refuses wrong shapes", () => {
    expect(() => runDetail([])).toThrow(ParseError);
    expect(() => spec({ requirements: [{ id: 3 }] }, "")).toThrow(ParseError);
  });
});

describe("diagnostics", () => {
  it("maps proven to errors, agreed to warnings, and drops paths outside the workspace", () => {
    const d = toDiagnostics([
      { id: "RF-1", tier: "PROVEN", path: "src/a.py", line: 12, claim: "off by one" },
      { id: "RF-2", tier: "AGREED", path: "./src/b.py", line: 1, claim: "localised?" },
      { id: "RF-3", tier: "PROVEN", path: "../../etc/passwd", line: 1, claim: "x" },
      { id: "RF-4", tier: "PROVEN", path: "/abs/path.py", line: 1, claim: "x" },
    ]);
    expect(d.map((x) => [x.path, x.line, x.severity, x.code])).toEqual([
      ["src/a.py", 11, "error", "RF-1"],
      ["src/b.py", 0, "warning", "RF-2"],
    ]);
  });
});

describe("webview shell", () => {
  it("allows only nonce scripts and local styles", () => {
    const policy = csp("vscode-resource:", "abc");
    expect(policy).toContain("default-src 'none'");
    expect(policy).toContain("script-src 'nonce-abc'");
    expect(policy).not.toContain("unsafe-inline");
    expect(policy).not.toContain("https:");
    const html = shell({ title: "<x>", cspSource: "vscode-resource:", nonce: "abc", scriptUri: "s.js", styleUri: "s.css" });
    expect(html).toContain('<script nonce="abc" src="s.js">');
    expect(html).toContain("&lt;x&gt;");
  });
});
