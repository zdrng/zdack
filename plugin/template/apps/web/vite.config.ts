import react from "@vitejs/plugin-react";
import { defineConfig, type Plugin } from "vite";

/**
 * The production page's Content Security Policy: scripts only from this origin (and the
 * bridge's WebAssembly), no inline script or style, no markup from strings (Trusted Types),
 * requests only to this origin. Only in the build: the dev server injects inline scripts.
 * A server should send it as a header too, with `frame-ancestors 'none'`, which a meta tag
 * cannot carry (references/shell-web.md, "Hardening").
 */
const CSP = [
  "default-src 'none'",
  "script-src 'self' 'wasm-unsafe-eval'",
  "style-src 'self'",
  "connect-src 'self'",
  "img-src 'self'",
  "base-uri 'none'",
  "form-action 'none'",
  "require-trusted-types-for 'script'",
  "trusted-types 'none'",
].join("; ");

const csp: Plugin = {
  name: "zdack-csp",
  apply: "build",
  transformIndexHtml: () => [
    { tag: "meta", attrs: { "http-equiv": "Content-Security-Policy", content: CSP }, injectTo: "head-prepend" },
  ],
};

// The API is served by server-shell on 127.0.0.1:3000; the page reaches it on its own origin.
const api = { "/todos": "http://127.0.0.1:3000" };

export default defineConfig({
  plugins: [react(), csp],
  build: { target: "es2022", modulePreload: { polyfill: false } },
  server: { host: "127.0.0.1", port: 5173, strictPort: true, proxy: api },
  preview: { host: "127.0.0.1", port: 4173, strictPort: true, proxy: api },
});
