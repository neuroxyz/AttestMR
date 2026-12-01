// The HTML shell for webviews. Content never goes into this markup: it is
// sent with postMessage and rendered with textContent by the page script.

import { randomBytes } from "node:crypto";

export function nonce(): string {
  return randomBytes(18).toString("base64url");
}

export function escapeHtml(s: string): string {
  return s.replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;").replace(/"/g, "&quot;").replace(/'/g, "&#39;");
}

export interface Shell {
  title: string;
  cspSource: string;
  nonce: string;
  scriptUri: string;
  styleUri: string;
}

export function csp(cspSource: string, n: string): string {
  return [`default-src 'none'`, `img-src ${cspSource}`, `style-src ${cspSource}`, `script-src 'nonce-${n}'`, `font-src ${cspSource}`, `form-action 'none'`, `base-uri 'none'`].join("; ");
}

export function shell(s: Shell): string {
  return `<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta http-equiv="Content-Security-Policy" content="${escapeHtml(csp(s.cspSource, s.nonce))}">
<meta name="viewport" content="width=device-width, initial-scale=1">
<link rel="stylesheet" href="${escapeHtml(s.styleUri)}">
<title>${escapeHtml(s.title)}</title>
</head>
<body>
<main id="app" aria-live="polite"><p class="muted">Loading…</p></main>
<script nonce="${escapeHtml(s.nonce)}" src="${escapeHtml(s.scriptUri)}"></script>
</body>
</html>`;
}
