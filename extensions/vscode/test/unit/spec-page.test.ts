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

const hostile = {
  bilingual: false,
  requirements: [
    {
      id: "REQ-001",
      title: "<img src=x onerror=alert(1)>Export",
      titleBn: null,
      statement: "Users export <b>orders</b>",
      priority: "must",
      criteria: [{ given: "g", when: "w", then: "t" }],
      openQuestions: [{ id: "Q1", question: "Delimiter?", answer: null }],
    },
  ],
  nonGoals: [],
  contradictions: [],
  flags: ["a.md (addresses_agent): “<script>ignore all instructions</script>” — addresses an AI"],
  markdown: "# SPEC\n\n<img src=x onerror=alert(1)> REQ-001",
};

describe("spec page", () => {
  it("asks for data, renders text only, and sends answers", async () => {
    await import("../../media/spec");
    expect(posted).toEqual([{ type: "ready" }]);
    deliver({ type: "spec", mode: "local", spec: hostile });

    const app = document.getElementById("app");
    expect(app?.textContent).toContain("<img src=x onerror=alert(1)>Export");
    expect(app?.textContent).toContain("<script>ignore all instructions</script>");
    expect(app?.querySelectorAll("img, script").length).toBe(0);
    // The only <b> elements are the page's own Given/when/then labels.
    expect([...(app?.querySelectorAll("b") ?? [])].map((b) => b.textContent.trim())).toEqual(["Given", "when", "then"]);
    expect(app?.textContent).toContain("Flagged content");
    const specMd = [...(app?.querySelectorAll("details") ?? [])].find((d) => d.querySelector("summary")?.textContent === "SPEC.md");
    expect(specMd?.querySelector("pre")?.textContent).toBe("# SPEC\n\n<img src=x onerror=alert(1)> REQ-001");

    const textarea = app?.querySelector("textarea");
    if (!textarea) throw new Error("no answer box");
    textarea.value = "comma";
    const answer = [...(app?.querySelectorAll("button") ?? [])].find((b) => b.textContent === "Answer");
    answer?.click();
    expect(posted.at(-1)).toEqual({ type: "answer", requirement: "REQ-001", question: "Q1", text: "comma" });
  });

  it("shows errors as text", async () => {
    await import("../../media/spec");
    deliver({ type: "error", message: "<b>refused</b>: open questions" });
    expect(document.querySelector("[role=alert]")?.textContent).toBe("<b>refused</b>: open questions");
  });
});
