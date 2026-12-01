import js from "@eslint/js";
import tseslint from "typescript-eslint";

export default tseslint.config(
  { ignores: ["dist", "out", "node_modules", ".vscode-test", "test/fixtures", "*.mjs"] },
  js.configs.recommended,
  ...tseslint.configs.strictTypeChecked,
  {
    languageOptions: {
      parserOptions: { project: ["./tsconfig.json", "./tsconfig.test.json"], tsconfigRootDir: import.meta.dirname },
    },
    rules: {
      "@typescript-eslint/restrict-template-expressions": ["error", { allowNumber: true }],
      // Webview scripts must never build markup from strings.
      "no-restricted-properties": [
        "error",
        { property: "innerHTML", message: "Use textContent; webview data is untrusted." },
        { property: "outerHTML", message: "Use textContent; webview data is untrusted." },
        { property: "insertAdjacentHTML", message: "Use textContent; webview data is untrusted." },
      ],
    },
  },
);
