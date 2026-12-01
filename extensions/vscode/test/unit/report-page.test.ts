// @vitest-environment happy-dom
import { beforeEach, describe, expect, it, vi } from "vitest";

const posted: unknown[] = [];

beforeEach(() => {
  posted.length = 0;
  document.body.replaceChildren();
  const app = document.createElement("main");
  app.id = "app";
  document.body.append(app);
  vi.stubGlobal("acquireVsCodeApi", () => ({ postMessage: (m: unknown) => posted.push(m) }));
  vi.resetModules();
});

function deliver(data: unknown): void {
  window.dispatchEvent(new MessageEvent("message", { data }));
}

describe("report page", () => {
  it("renders findings as text and asks the extension to open files and run proofs", async () => {
    await import("../../media/report");
    deliver({
      type: "report",
      report: {
        markdown: "<details><summary>x</summary><script>alert(1)</script></details>",
        ready: false,
        blocking: ["1 proven review finding(s)"],
        findings: [
          { id: "RF-1", tier: "PROVEN", path: "src/app.py", line: 2, claim: "<img src=x onerror=alert(1)> off by one" },
          { id: "RF-2", tier: "AGREED", path: "src/app.py", line: 1, claim: "rounding?" },
        ],
      },
    });
    const app = document.getElementById("app");
    expect(app?.querySelector("h1")?.textContent).toBe("Blocked");
    expect(app?.querySelectorAll("img, script").length).toBe(0);
    expect(app?.querySelector("pre")?.textContent).toContain("<script>alert(1)</script>");
    const buttons = [...(app?.querySelectorAll("button") ?? [])];
    expect(buttons.filter((b) => b.textContent === "Run proof locally").length).toBe(1);
    buttons.find((b) => b.textContent === "Run proof locally")?.click();
    buttons.find((b) => b.textContent === "Open")?.click();
    expect(posted.slice(-2)).toEqual([
      { type: "proof", finding: "RF-1" },
      { type: "open", finding: "RF-1" },
    ]);

    deliver({ type: "proof", result: { finding: "RF-1", head: "reproduced", base: "not_reproduced" } });
    expect(app?.textContent).toContain("On this branch the proof fails (the defect is shown); on the base it passes (no defect shown).");
  });
});
