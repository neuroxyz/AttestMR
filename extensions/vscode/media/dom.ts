// DOM helpers for webview pages. Text is only ever set with textContent, so
// spec, report and model text can never become markup.

export interface VsCodeApi {
  postMessage(message: unknown): void;
}

declare function acquireVsCodeApi(): VsCodeApi;

let api: VsCodeApi | undefined;

/** acquireVsCodeApi may be called once per page. */
export function vscode(): VsCodeApi {
  api ??= acquireVsCodeApi();
  return api;
}

type Child = Node | string | null | undefined | false;

export function h<K extends keyof HTMLElementTagNameMap>(tag: K, attrs: Record<string, string> = {}, ...children: Child[]): HTMLElementTagNameMap[K] {
  const el = document.createElement(tag);
  for (const [k, v] of Object.entries(attrs)) {
    // Event handlers and URLs are never set from data.
    if (k.startsWith("on") || k === "href" || k === "src" || k === "style") {
      continue;
    }
    el.setAttribute(k, v);
  }
  for (const c of children) {
    if (c === null || c === undefined || c === false) {
      continue;
    }
    el.append(typeof c === "string" ? document.createTextNode(c) : c);
  }
  return el;
}

export function button(label: string, onClick: () => void, cls = ""): HTMLButtonElement {
  const b = h("button", { type: "button", class: cls }, label);
  b.addEventListener("click", onClick);
  return b;
}

export function render(...children: Child[]): void {
  const app = document.getElementById("app");
  if (app === null) {
    return;
  }
  app.replaceChildren();
  for (const c of children) {
    if (c !== null && c !== undefined && c !== false) {
      app.append(typeof c === "string" ? document.createTextNode(c) : c);
    }
  }
}

export function banner(kind: "error" | "notice", message: string): HTMLElement {
  return h("div", { class: `banner ${kind}`, role: kind === "error" ? "alert" : "status" }, message);
}

export function str(v: unknown): string {
  return typeof v === "string" ? v : "";
}

export function list<T>(v: unknown): T[] {
  return Array.isArray(v) ? (v as T[]) : [];
}
