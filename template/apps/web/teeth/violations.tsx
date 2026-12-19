// The lint rules' teeth (scripts/verify.sh, "Web shell"): every line after a `teeth:` comment
// must be reported by exactly that rule, and nothing else may be reported. Never edit this to
// get green; it fails when a rule the web shell relies on is switched off or stops working.
import type { ReactElement } from "react";
import type { Failure } from "../src/bridge/zdack_app.js";
// teeth: no-restricted-imports
import { defineConfig } from "vite";

export const imported: unknown = defineConfig;

export function notExhaustive(failure: Failure): string {
  // teeth: @typescript-eslint/switch-exhaustiveness-check
  switch (failure) {
    case "Network":
      return "offline";
  }
  return "";
}

export function markup(): ReactElement {
  // teeth: no-restricted-syntax
  return <div dangerouslySetInnerHTML={{ __html: "<b>x</b>" }} />;
}

export function sink(text: string): void {
  // teeth: no-restricted-syntax
  document.body.innerHTML = text;
}

export function evaluate(code: string): unknown {
  // teeth: no-eval
  return eval(code);
}
