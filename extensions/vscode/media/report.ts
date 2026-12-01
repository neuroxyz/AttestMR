// Report view page: status, blocking reasons, findings with actions, and
// the full report text. Everything is rendered as text.

import { banner, button, h, list, render, str, vscode } from "./dom";

interface Finding {
  id: string;
  tier: string;
  path: string;
  line: number;
  claim: string;
}
interface Report {
  markdown: string;
  ready: boolean;
  blocking: string[];
  findings: Finding[];
}

let report: Report | null = null;
const proofs = new Map<string, string>();
let note: HTMLElement | null = null;

const OUTCOME: Record<string, string> = {
  reproduced: "fails (the defect is shown)",
  not_reproduced: "passes (no defect shown)",
  timeout: "timed out",
};

function outcome(v: string): string {
  return OUTCOME[v] ?? v;
}

function finding(f: Finding): HTMLElement {
  const proof = proofs.get(f.id);
  return h(
    "li",
    { class: "finding" },
    h("span", { class: `tier ${f.tier === "PROVEN" ? "PROVEN" : "AGREED"}` }, f.tier),
    h("span", { class: "id" }, f.id),
    h("span", { class: "loc" }, `${f.path}:${f.line}`),
    h("span", {}, f.claim),
    button("Open", () => {
      vscode().postMessage({ type: "open", finding: f.id });
    }),
    f.tier === "PROVEN" &&
      button("Run proof locally", () => {
        vscode().postMessage({ type: "proof", finding: f.id });
      }),
    proof !== undefined && h("div", { class: "answer" }, proof),
  );
}

function show(): void {
  if (report === null) {
    return;
  }
  const r = report;
  const proven = list<Finding>(r.findings).filter((f) => f.tier === "PROVEN");
  const agreed = list<Finding>(r.findings).filter((f) => f.tier !== "PROVEN");
  render(
    note,
    h(
      "section",
      { class: `card ${r.ready ? "ready" : "blocked"}` },
      h("h1", {}, r.ready ? "Ready for human review" : "Blocked"),
      r.ready ? h("p", { class: "muted" }, "Nothing blocks this change. ProofGate never merges; a person decides.") : h("ul", {}, ...list<string>(r.blocking).map((b) => h("li", {}, b))),
      h("div", { class: "actions" }, button("Refresh", () => {
        vscode().postMessage({ type: "refresh" });
      })),
    ),
    proven.length > 0 && h("section", { class: "card" }, h("h2", {}, "Proven findings"), h("p", { class: "muted" }, "Each has a proof that fails on the work branch."), h("ul", {}, ...proven.map(finding))),
    agreed.length > 0 && h("section", { class: "card" }, h("h2", {}, "Questions both reviewers raised"), h("ul", {}, ...agreed.map(finding))),
    h("details", { class: "card" }, h("summary", {}, "Full report"), h("pre", {}, r.markdown)),
  );
}

window.addEventListener("message", (event: MessageEvent<unknown>) => {
  const m = event.data as Record<string, unknown> | null;
  if (m === null || typeof m !== "object") {
    return;
  }
  switch (m.type) {
    case "report":
      report = m.report as Report;
      note = null;
      break;
    case "proof": {
      const r = (m.result ?? {}) as Record<string, unknown>;
      proofs.set(str(r.finding), `On this branch the proof ${outcome(str(r.head))}; on the base it ${outcome(str(r.base))}.`);
      break;
    }
    case "error":
      note = banner("error", str(m.message));
      if (report === null) {
        render(note);
        return;
      }
      break;
    default:
      return;
  }
  show();
});

vscode().postMessage({ type: "ready" });
