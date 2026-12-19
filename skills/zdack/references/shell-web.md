# Shell profile: TypeScript + React (web)

The web shell renders, forwards and executes. Nothing else. The template's `apps/web` is the reference (`src/core.ts`, `src/effects.ts`, `src/App.tsx`). It runs the same `app-core` as the Android shell, compiled to WebAssembly: the rules are never written in TypeScript.

```
React ──UiEvent──▶ WebApp.dispatch (WebAssembly: bindings → app_core::update)
React ◀──Update { screen, effects }──┘
effects.ts executes each HttpEffect ──{ type: "HttpDone", requestId, result }──▶ dispatch
```

## The bridge

`crates/bindings` serves both shells from one set of types and one translation: feature `uniffi` (default) for Kotlin and Swift, feature `web` for TypeScript (`src/web.rs`: `WebApp` over `wasm-bindgen`, the types as TypeScript by `tsify`). `apps/web/scripts/bridge.sh` (`pnpm bridge`) builds it for `wasm32-unknown-unknown` and runs `wasm-bindgen --target web` into `src/bridge/`: `zdack_app.js`, the module, and `zdack_app.d.ts` with `WebApp` and every protocol type. That directory is generated, ignored by git and never edited. Run `pnpm bridge` after every change to `app-core` or the bridge.

How values cross: plain objects; enums with data as unions tagged by `type` (`{ type: "CompletePressed", id, idempotencyKey }`); unit enums as string unions (`"Network" | …`); fields in camelCase; `Option` as `undefined`; the 64-bit request IDs as `bigint`, so none is ever rounded. `dispatch` throws only for a shell bug (a value the types rule out, a malformed key), never for a user mistake: those are part of the `Screen`.

The `wasm-bindgen` crate is pinned to the exact version of the `wasm-bindgen` CLI (`=0.2.130`, the dev shell's `wasm-bindgen-cli_0_2_130`); `bridge.sh` refuses a mismatch. Bump both together.

## Responsibilities

| Allowed | Not allowed |
|---|---|
| Draw `Screen` exactly as received | Decide whether a button is enabled or input is valid |
| Send `UiEvent`s for user actions | Filter, sort or transform business data |
| Execute `HttpEffect`s, map status codes to `CallResult` | Retry with a new idempotency key |
| Check that a server answer has the shape the bridge's types declare (`effects.ts`), else `Protocol` | Validate titles or any other domain value (the bridge parses them) |
| Send every `CallResult` back, in the order it arrives | Cancel, drop or reorder answers (the core decides which are stale) |
| `crypto.randomUUID()` for idempotency keys, one per press | Keep its own copy of business state |
| Platform concerns: routing, focus, the session | Call the server outside an `HttpEffect` |

If the UI needs information the `Screen` does not have, add it to `ViewModel` in `app-core` (with a property), not to TypeScript.

## Code rules

- **One core per page**, started before the first render (`startCore` in `core.ts`), read by React through `useSyncExternalStore`. Never start it in a `useEffect`: React's strict mode runs effects twice, and the core would see two `Started`.
- **Exhaustive `switch` without `default`** over every generated union (`Call`, `CallResult`, `Failure`, `TitleProblem`, `UiEvent`) in a function with a declared return type. A new Rust variant is then a type error (`noImplicitReturns`) and a lint error (`switch-exhaustiveness-check`).
- **The checkbox shows the core's state, not the click.** A controlled input renders `row.done`; ticking sends `CompletePressed`, and the box turns checked when the core says so (after the server confirmed). Tests click and then wait for the state (`expect(box).toBeChecked()`), never `check()`.
- **No `any`, no casts to a protocol type.** Data from the server is `unknown` until it is checked field by field against the declared shape (`serverTodo` in `effects.ts`); a value the bridge's types do not admit (a negative or fractional ID) becomes `Failure: "Protocol"`, never an exception in `dispatch`.
- **Imports in `src/`:** only `react`, `react-dom/client` and local files (`no-restricted-imports`). Anything else is a dependency to review first (below).

## Strictness

- These files are rule files: the zdack hooks ask before any change to `tsconfig.json`, `eslint.config.js`, `vite.config.ts`, `playwright.config.ts`, `pnpm-workspace.yaml` or `teeth/`.
- `tsconfig.json`: `strict`, `noUncheckedIndexedAccess`, `exactOptionalPropertyTypes`, `noImplicitReturns`, `noImplicitOverride`, `noPropertyAccessFromIndexSignature`, `noUnusedLocals`/`Parameters`, `verbatimModuleSyntax`. Never relaxed to get green.
- ESLint: typescript-eslint `strictTypeChecked` and `stylisticTypeChecked`, `react-hooks`, plus `switch-exhaustiveness-check` (no `default` counts as exhaustive), `strict-boolean-expressions`, `explicit-function-return-type`, no `eval`/`new Function`, no HTML sinks (`dangerouslySetInnerHTML`, `innerHTML`, `outerHTML`, `insertAdjacentHTML`, `document.write`), unused `eslint-disable` comments are errors. An exception is an `eslint-disable-next-line <rule> -- <reason>` on the one line, reviewed like `#[expect]`.
- **Teeth:** `apps/web/teeth/violations.tsx` holds one violation per rule the shell relies on, each under a `// teeth: <rule>` comment. `verify.sh` lints it and fails if a rule does not report its line, or anything else is reported. Never edit it to get green.
- TypeScript 6.0: typescript-eslint's typed rules do not support TypeScript 7 (the native compiler) yet. Move when they do.

## Hardening

- **Content Security Policy** on the built page (`vite.config.ts`, plugin `zdack-csp`): `default-src 'none'`, scripts only from the page's origin plus `'wasm-unsafe-eval'` for the bridge, no inline script or style, `connect-src 'self'`, `base-uri 'none'`, `form-action 'none'`, and **Trusted Types** (`require-trusted-types-for 'script'; trusted-types 'none'`): the browser refuses every HTML sink with a string. Only in the build: Vite's dev server injects inline scripts. A meta tag cannot carry `frame-ancestors`: the server that serves the page should send the policy as a header with `frame-ancestors 'none'`.
- **No inline styles** (`style={{…}}`): the policy blocks them. Use the stylesheet.
- **The session.** The template sends a demo bearer token, as the Android sample does. A real app keeps the session in an `HttpOnly; Secure; SameSite=Strict` cookie that script cannot read, and the server checks it; the effect runner then sends `credentials: "same-origin"`.
- **Requests** go only to the page's own origin (`connect-src 'self'`; Vite's proxy in development and preview), with a timeout, `cache: "no-store"`.

## Dependencies

- `pnpm-workspace.yaml`: no dependency runs install scripts (`onlyBuiltDependencies: []`), a version must be a week old before it can be installed (`minimumReleaseAge`), exact versions (`saveExact`). `verify.sh` installs with `--frozen-lockfile`: the lockfile is the truth.
- Runtime dependencies are `react` and `react-dom`, nothing else. A new one is a reviewed decision, like `allowed-deps` for the core: what it does, who maintains it, what it can reach, whether twenty lines would do.
- `@playwright/test` is exactly the version of the dev shell's browsers (`$PLAYWRIGHT_VERSION`, nixpkgs' `playwright-driver`). Bump both together.

## Tools

The zdack dev shell (`nix develop`) has Node, pnpm, `wasm-bindgen-cli` of the right version and Playwright's browsers (`PLAYWRIGHT_BROWSERS_PATH`). Without Nix: Node 24, pnpm, `cargo install --locked wasm-bindgen-cli --version <the crate's version>`, `rustup target add wasm32-unknown-unknown`, and `pnpm exec playwright install chromium`.

## Checks

`scripts/verify.sh`, step "Web shell: types and lints" (every mode, so the Stop hook covers it): installs from the lockfile, regenerates the bridge, runs `tsc` and ESLint, and the teeth. Step "Web shell: build and browser tests" (normal and `--full`): `vite build`, checks that the page carries its policy, and runs `e2e/` with Playwright against the built page (`vite preview`), the real `server-shell` and both cores, nothing mocked. Every browser test fails on a script error, a console error or a policy violation; one test shows that the page cannot turn a string into markup.

## What zdack guarantees here, and what not

Guaranteed by the core and its spec: every decision the page shows. Checked by the compiler: that the shell handles every event, effect, result and failure the bridge declares. Tested: the main flows end to end, the policy in force. Not guaranteed: layout, accessibility, React, the browser, the HTTP client. Keep the shell small enough to review by eye.
