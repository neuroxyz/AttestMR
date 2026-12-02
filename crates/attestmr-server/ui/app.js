// AttestMR team view: a read-only client of the server's JSON API.
//
// Everything shown here can contain text from documents, repositories and
// model output, so it is only ever put into the page as text nodes, never
// as HTML. The token stays in sessionStorage for this tab.
"use strict";

const TOKEN_KEY = "attestmr.token";
const $ = (id) => document.getElementById(id);

function el(tag, attrs, ...children) {
  const n = document.createElement(tag);
  for (const [k, v] of Object.entries(attrs || {})) {
    if (k === "class") n.className = v;
    else if (k === "onclick") n.addEventListener("click", v);
    else n.setAttribute(k, v);
  }
  for (const c of children.flat()) {
    if (c === null || c === undefined) continue;
    n.append(c instanceof Node ? c : document.createTextNode(String(c)));
  }
  return n;
}

function pill(status) {
  return el("span", { class: "pill s-" + status }, String(status).replaceAll("_", " "));
}

function when(t) {
  const d = new Date(t);
  return isNaN(d) ? String(t) : d.toLocaleString();
}

class Unauthorized extends Error {}

async function api(path) {
  const token = sessionStorage.getItem(TOKEN_KEY);
  if (!token) throw new Unauthorized("no token");
  const r = await fetch(path, { headers: { authorization: "Bearer " + token }, cache: "no-store" });
  if (r.status === 401) throw new Unauthorized("bad token");
  const body = await r.json().catch(() => ({}));
  if (!r.ok) throw new Error(body.status || body.error || r.status + " " + r.statusText);
  return body;
}

// ---------- a small Markdown renderer that only creates text nodes ----------

const ENTITIES = { "&lt;": "<", "&gt;": ">", "&amp;": "&", "&quot;": '"', "&#39;": "'", "&#47;": "/", "&#96;": "`", "&#124;": "|" };
function decode(s) {
  return s
    .replace(/&#(\d{1,7});/g, (m, n) => (Number(n) <= 0x10ffff ? String.fromCodePoint(Number(n)) : m))
    .replace(/&(lt|gt|amp|quot);/g, (m) => ENTITIES[m]).replace(/\\([\\`*_{}\[\]()#+\-.!|<>~])/g, "$1");
}

// `code`, **bold** and [text](https://...) inside a line.
function inline(text) {
  const out = [];
  const re = /(`[^`]+`)|(\*\*[^*]+\*\*)|(\[[^\]]+\]\((https?:\/\/[^)\s]+)\))/g;
  let last = 0, m;
  while ((m = re.exec(text))) {
    if (m.index > last) out.push(decode(text.slice(last, m.index)));
    if (m[1]) out.push(el("code", {}, m[1].slice(1, -1)));
    else if (m[2]) out.push(el("strong", {}, decode(m[2].slice(2, -2))));
    else {
      const label = m[3].slice(1, m[3].indexOf("]("));
      out.push(el("a", { href: m[4], rel: "noopener noreferrer", target: "_blank" }, decode(label)));
    }
    last = re.lastIndex;
  }
  if (last < text.length) out.push(decode(text.slice(last)));
  return out;
}

// Cells of `| a | b \| c |`, keeping escaped pipes inside cells.
function splitRow(line) {
  const inner = line.trim().replace(/^\|/, "").replace(/\|$/, "");
  return inner.split(/(?<!\\)\|/).map((c) => c.trim());
}

function markdown(src) {
  const root = el("div", { class: "md" });
  const stack = [root];
  const top = () => stack[stack.length - 1];
  let list = null, para = [], code = null, table = null;
  const flush = () => {
    if (para.length) top().append(el("p", {}, inline(para.join(" "))));
    para = [];
    list = null;
  };
  for (const raw of src.split("\n")) {
    const line = raw.replace(/\s+$/, "");
    if (code) {
      if (/^\s*```/.test(line)) { top().append(el("pre", {}, el("code", {}, code.join("\n")))); code = null; }
      else code.push(raw);
      continue;
    }
    let m;
    if (/^<!--.*-->$/.test(line.trim())) continue;
    if (/^\s*\|.*\|\s*$/.test(line)) {
      // Pipe table: header row, then a |---| row, then body rows.
      const cells = splitRow(line);
      if (cells.every((c) => /^:?-{3,}:?$/.test(c))) continue;
      if (!table) {
        flush();
        table = el("table", {}, el("thead", {}, el("tr", {}, cells.map((c) => el("th", {}, inline(c))))), el("tbody"));
        top().append(table);
      } else table.tBodies[0].append(el("tr", {}, cells.map((c) => el("td", {}, inline(c)))));
      continue;
    }
    table = null;
    if (/^\s*```/.test(line)) { flush(); code = []; }
    else if ((m = line.match(/^<details><summary>(.*)<\/summary>$/))) {
      flush();
      const d = el("details", {}, el("summary", {}, inline(m[1])));
      top().append(d);
      stack.push(d);
    } else if (line === "</details>") { flush(); if (stack.length > 1) stack.pop(); }
    else if ((m = line.match(/^(#{1,4})\s+(.*)$/))) { flush(); top().append(el("h" + Math.min(m[1].length + 1, 4), {}, inline(m[2]))); }
    else if ((m = line.match(/^\s*[-*]\s+(.*)$/))) {
      if (para.length) flush();
      if (!list) { list = el("ul"); top().append(list); }
      list.append(el("li", {}, inline(m[1])));
    } else if (/^\s+\S/.test(line) && list && list.lastChild) {
      list.lastChild.append(el("br"), ...inline(line.trim()));
    } else if (line.trim() === "") flush();
    else { list = null; para.push(line.trim()); }
  }
  if (code) top().append(el("pre", {}, el("code", {}, code.join("\n"))));
  flush();
  return root;
}

// ---------- views ----------

async function runsView(view) {
  $("where").textContent = "Runs";
  const runs = await api("/api/runs?limit=100");
  const counts = {};
  for (const r of runs) counts[r.status] = (counts[r.status] || 0) + 1;
  view.append(el("div", { class: "card grid" },
    el("div", { class: "stat" }, el("div", { class: "muted" }, "Runs shown"), el("div", { class: "v" }, runs.length)),
    ...["waiting_for_human", "running", "completed", "failed"].map((s) =>
      el("div", { class: "stat" }, el("div", { class: "muted" }, s.replaceAll("_", " ")), el("div", { class: "v" }, counts[s] || 0)))));
  const rows = runs.map((r) => el("tr", { class: "link", onclick: () => { location.hash = "#/runs/" + encodeURIComponent(r.id); } },
    el("td", { class: "mono" }, el("a", { href: "#/runs/" + encodeURIComponent(r.id) }, r.id)),
    el("td", {}, pill(r.status)),
    el("td", { class: "muted" }, when(r.created_at))));
  view.append(el("div", { class: "card" }, el("h2", {}, "Recent runs"),
    runs.length ? el("table", {}, el("thead", {}, el("tr", {}, el("th", {}, "Run"), el("th", {}, "Status"), el("th", {}, "Started"))), el("tbody", {}, rows))
                : el("p", { class: "muted" }, "No runs yet. Start one with attestmr ingest.")));
}

const TABS = ["Report", "Steps", "Spec", "Events"];

async function runView(view, id, tab) {
  $("where").textContent = "Run " + id;
  const run = await api("/api/runs/" + encodeURIComponent(id));
  const cost = run.cost && run.cost.total !== undefined ? "$" + Number(run.cost.total).toFixed(2) : "";
  view.append(el("div", { class: "card" },
    el("p", {}, el("a", { href: "#/" }, "← All runs")),
    el("h1", { class: "mono" }, id),
    el("p", {}, pill(run.status), " ", el("span", { class: "muted" }, run.repo + " · base " + run.base_ref + (cost ? " · model cost " + cost : "")))));
  const body = el("div", { class: "card" });
  const tabs = el("div", { class: "tabs", role: "tablist" }, TABS.map((t) =>
    el("button", { type: "button", role: "tab", "aria-selected": String(t === tab), onclick: () => { location.hash = "#/runs/" + encodeURIComponent(id) + "/" + t.toLowerCase(); } }, t)));
  body.append(tabs);
  view.append(body);
  const pane = el("div", {});
  body.append(pane);
  if (tab === "Steps") {
    pane.append(el("table", {}, el("thead", {}, el("tr", {}, el("th", {}, "Step"), el("th", {}, "Status"), el("th", {}, "Attempts"), el("th", {}, "Note"))),
      el("tbody", {}, (run.steps || []).map((s) => el("tr", {},
        el("td", { class: "mono" }, s.kind), el("td", {}, pill(s.status)), el("td", {}, s.attempts ?? ""),
        el("td", { class: "muted" }, s.error || (run.cost && run.cost.by_step && run.cost.by_step[s.kind] !== undefined ? "$" + Number(run.cost.by_step[s.kind]).toFixed(2) : "")))))));
  } else if (tab === "Spec") {
    try { pane.append(markdown((await api("/api/runs/" + encodeURIComponent(id) + "/spec")).markdown)); }
    catch (e) { if (e instanceof Unauthorized) throw e; pane.append(el("p", { class: "muted" }, String(e.message))); }
  } else if (tab === "Events") {
    const events = await api("/api/runs/" + encodeURIComponent(id) + "/events");
    pane.append(...events.map((e) => el("div", { class: "event" },
      el("span", { class: "muted" }, when(e.created_at)),
      el("span", { class: "mono" }, (e.step ? e.step + " · " : "") + e.kind),
      el("pre", {}, JSON.stringify(e.payload, null, 2)))));
    if (!events.length) pane.append(el("p", { class: "muted" }, "No events."));
  } else {
    try {
      const r = await api("/api/runs/" + encodeURIComponent(id) + "/report");
      pane.append(markdown(r.markdown || ""));
    } catch (e) { if (e instanceof Unauthorized) throw e; pane.append(el("p", { class: "muted" }, "No report yet: " + e.message)); }
  }
}

async function route() {
  const view = $("view");
  view.replaceChildren();
  const signedIn = !!sessionStorage.getItem(TOKEN_KEY);
  $("login").hidden = signedIn;
  $("signout").hidden = !signedIn;
  if (!signedIn) { $("where").textContent = ""; $("token").focus(); return; }
  const parts = location.hash.replace(/^#\/?/, "").split("/").map(decodeURIComponent);
  try {
    if (parts[0] === "runs" && parts[1]) {
      const tab = TABS.find((t) => t.toLowerCase() === (parts[2] || "report")) || "Report";
      await runView(view, parts[1], tab);
    } else await runsView(view);
  } catch (e) {
    if (e instanceof Unauthorized) {
      sessionStorage.removeItem(TOKEN_KEY);
      $("login-error").textContent = "That token was not accepted.";
      return route();
    }
    view.append(el("div", { class: "card" }, el("p", { class: "error" }, String(e.message))));
  }
}

document.addEventListener("DOMContentLoaded", () => {
  $("login-form").addEventListener("submit", (ev) => {
    ev.preventDefault();
    sessionStorage.setItem(TOKEN_KEY, $("token").value.trim());
    $("token").value = "";
    $("login-error").textContent = "";
    route();
  });
  $("signout").addEventListener("click", () => { sessionStorage.removeItem(TOKEN_KEY); route(); });
  window.addEventListener("hashchange", route);
  route();
});
