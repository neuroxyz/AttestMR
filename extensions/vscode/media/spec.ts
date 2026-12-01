// Spec view page. Receives the spec as data and sends back user actions.

import { banner, button, h, list, render, str, vscode } from "./dom";

interface Question {
  id: string;
  question: string;
  answer: string | null;
}
interface Requirement {
  id: string;
  title: string;
  titleBn: string | null;
  statement: string;
  priority: string;
  criteria: { given: string; when: string; then: string }[];
  openQuestions: Question[];
}
interface Spec {
  bilingual: boolean;
  requirements: Requirement[];
  nonGoals: string[];
  contradictions: string[];
  flags: string[];
  markdown: string;
}

let note: HTMLElement | null = null;
let busy = false;

function send(message: Record<string, unknown>): void {
  if (busy) {
    return;
  }
  busy = true;
  document.body.classList.add("busy");
  vscode().postMessage(message);
}

function question(req: string, q: Question): HTMLElement {
  if (q.answer !== null) {
    return h("li", {}, h("span", { class: "q" }, `${q.id}: ${q.question}`), h("div", { class: "answer" }, `Answered: ${q.answer}`));
  }
  const input = h("textarea", { rows: "2", "aria-label": `Answer to ${q.id}`, placeholder: "Your answer" });
  const submit = button("Answer", () => {
    if (input.value.trim() !== "") {
      send({ type: "answer", requirement: req, question: q.id, text: input.value });
    }
  });
  return h("li", { class: "open" }, h("span", { class: "q" }, `${q.id}: ${q.question}`), h("div", { class: "answer-form" }, input, submit));
}

function requirement(r: Requirement): HTMLElement {
  const qs = list<Question>(r.openQuestions);
  return h(
    "section",
    { class: "card" },
    h("h2", {}, h("span", { class: "id" }, r.id), ` ${r.title}`, h("span", { class: `pill ${r.priority}` }, r.priority)),
    r.titleBn !== null && h("p", { class: "bn", lang: "bn" }, r.titleBn),
    h("p", {}, r.statement),
    h(
      "ol",
      { class: "criteria" },
      ...list<Requirement["criteria"][number]>(r.criteria).map((c) => h("li", {}, h("b", {}, "Given "), c.given, h("b", {}, " when "), c.when, h("b", {}, " then "), c.then)),
    ),
    qs.length > 0 && h("div", { class: "questions" }, h("h3", {}, "Open questions"), h("ul", {}, ...qs.map((q) => question(r.id, q)))),
  );
}

function show(spec: Spec, mode: string): void {
  const reqs = list<Requirement>(spec.requirements);
  const unanswered = reqs.reduce((n, r) => n + list<Question>(r.openQuestions).filter((q) => q.answer === null).length, 0);
  const contradictions = list<string>(spec.contradictions);
  const flags = list<string>(spec.flags);
  render(
    note,
    h(
      "header",
      {},
      h("h1", {}, "Specification"),
      h("p", { class: "muted" }, `${reqs.length} requirement(s) · ${unanswered} open question(s)${mode === "team" ? " · team server" : ""}`),
      h(
        "div",
        { class: "actions" },
        button("Approve spec", () => {
          send({ type: "approve" });
        }, "primary"),
        button("Refresh", () => {
          send({ type: "refresh" });
        }),
      ),
    ),
    flags.length > 0 &&
      h(
        "section",
        { class: "card warn" },
        h("h2", {}, "Flagged content"),
        h("p", { class: "muted" }, "These passages look like instructions aimed at an automated agent. AttestMR treats them as data and did not act on them."),
        h("ul", {}, ...flags.map((f) => h("li", {}, f))),
      ),
    contradictions.length > 0 && h("section", { class: "card warn" }, h("h2", {}, "Contradictions"), h("ul", {}, ...contradictions.map((c) => h("li", {}, c)))),
    ...reqs.map((r) => requirement(r)),
    // The document as written: shown as text, never rendered as markup.
    str(spec.markdown) !== "" && h("details", { class: "card" }, h("summary", {}, "SPEC.md"), h("pre", {}, str(spec.markdown))),
    list<string>(spec.nonGoals).length > 0 && h("section", { class: "card" }, h("h2", {}, "Non-goals"), h("ul", {}, ...list<string>(spec.nonGoals).map((g) => h("li", {}, g)))),
  );
}

window.addEventListener("message", (event: MessageEvent<unknown>) => {
  const m = event.data as Record<string, unknown> | null;
  if (m === null || typeof m !== "object") {
    return;
  }
  busy = false;
  document.body.classList.remove("busy");
  switch (m.type) {
    case "spec":
      show(m.spec as Spec, str(m.mode));
      note = null;
      break;
    case "notice":
      note = banner("notice", str(m.message));
      break;
    case "error":
      note = banner("error", str(m.message));
      render(note);
      break;
  }
});

vscode().postMessage({ type: "ready" });
