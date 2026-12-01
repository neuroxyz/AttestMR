import { defineConfig } from "@vscode/test-cli";

export default defineConfig({
  files: "out/test/integration/**/*.test.js",
  workspaceFolder: "test/fixtures/workspace",
  launchArgs: ["--disable-extensions"],
  env: { PROOFGATE_FAKE_LOG: `${import.meta.dirname}/out/fake-cli.log` },
});
