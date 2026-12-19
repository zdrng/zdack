// typescript-eslint's strictest type-checked rules, plus the web shell's own rules
// (references/shell-web.md). Never turn one off to get green; an exception is an
// `eslint-disable-next-line <rule> -- <reason>` comment on the one line, reviewed like `#[expect]`.
import js from "@eslint/js";
import { defineConfig } from "eslint/config";
import reactHooks from "eslint-plugin-react-hooks";
import tseslint from "typescript-eslint";

/** HTML from strings is how script gets in: React renders text, never markup. */
const noHtmlSinks = [
  {
    selector: "JSXAttribute[name.name='dangerouslySetInnerHTML']",
    message: "Render text through React; never markup from a string.",
  },
  {
    selector: "MemberExpression[property.name=/^(innerHTML|outerHTML)$/]",
    message: "Render text through React; never markup from a string.",
  },
  {
    selector: "CallExpression[callee.property.name=/^(insertAdjacentHTML|write|writeln)$/]",
    message: "Render text through React; never markup from a string.",
  },
];

export default defineConfig(
  { ignores: ["dist", "src/bridge", "playwright-report", "test-results", "teeth"] },
  js.configs.recommended,
  tseslint.configs.strictTypeChecked,
  tseslint.configs.stylisticTypeChecked,
  reactHooks.configs.flat.recommended,
  {
    languageOptions: {
      parserOptions: { projectService: true, tsconfigRootDir: decodeURIComponent(new URL(".", import.meta.url).pathname) },
    },
    linterOptions: { reportUnusedDisableDirectives: "error" },
    rules: {
      // A new variant in Rust is a type error here until every switch handles it.
      "@typescript-eslint/switch-exhaustiveness-check": [
        "error",
        { considerDefaultExhaustiveForUnions: false, requireDefaultForNonUnion: true },
      ],
      "@typescript-eslint/strict-boolean-expressions": "error",
      "@typescript-eslint/explicit-function-return-type": "error",
      "no-eval": "error",
      "no-new-func": "error",
      "no-restricted-syntax": ["error", ...noHtmlSinks],
    },
  },
  {
    // The shell's sources: rendering and effects only. Anything else they would import is a
    // dependency to review first (references/shell-web.md, "Dependencies").
    files: ["src/**", "teeth/**"],
    rules: {
      "no-restricted-imports": [
        "error",
        {
          patterns: [
            {
              regex: "^(?!(react|react-dom/client)$|\\.{1,2}/)",
              message: "The web shell renders and executes effects; a new import is a reviewed dependency.",
            },
          ],
        },
      ],
    },
  },
);
