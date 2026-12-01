// Bundles the extension host code; webview scripts in media/ are bundled
// separately for the browser so they never see Node APIs.
import * as esbuild from "esbuild";

const production = process.argv.includes("--production");

await esbuild.build({
  entryPoints: ["src/extension.ts"],
  bundle: true,
  format: "cjs",
  platform: "node",
  target: "node20",
  outfile: "dist/extension.js",
  external: ["vscode"],
  minify: production,
  sourcemap: !production,
  sourcesContent: false,
  logLevel: "warning",
});

await esbuild.build({
  entryPoints: ["media/spec.ts", "media/report.ts"],
  bundle: true,
  format: "iife",
  platform: "browser",
  target: "es2022",
  outdir: "dist/media",
  minify: production,
  sourcemap: false,
  logLevel: "warning",
});
