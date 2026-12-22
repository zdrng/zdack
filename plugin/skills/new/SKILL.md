---
name: new
description: Create a new zdack project (Rust core + chosen shells) from the zdack template, green from the first minute.
disable-model-invocation: true
argument-hint: "[directory] [shells: server, android, web]"
---

# zdack: new project

Arguments: $ARGUMENTS
(If the line above still shows a placeholder, use what the user asked for in their message.)

The template ships with zdack: `template/` in the zdack installation, i.e. `../../template` relative to this skill's folder. It is a complete, verified example (a todo app with server, app core, bridge, an Android and a web shell) that doubles as the starting point.

## 1. Decide the shape

If not given in the arguments, ask once:
- target directory and project name
- which parts: **server** (`server-core` + `server-shell`), **app** (`app-core` + `bindings`) with its shells, **android** (`bindgen` + `apps/android`) and/or **web** (`apps/web`), or all
- keep the todo example as a working reference to replace step by step (recommended), or strip it to an empty skeleton

## 2. Copy

- Copy the template into the target directory, excluding `target/`, `mutants.out*`, `.zdack/` (what was approved there is the template's todo app, not the user's specification) and `zdack.toml`, which comes last.
- **New projects start as a draft.** Nothing in them is approved by the user yet, so there is nothing to protect and no reason to ask about every edit. Write `zdack.toml` as the last file of this step, with `mode = "draft"` in its `[zdack]` table and the changes below: from that moment the hooks are active and only the user switches the mode. If the user wants to approve the specification from the start, leave `mode` out; their message `zdack promote` then records what the template's `spec.rs` files say. Add an `assumptions.md` with one line saying what it is for.
- Remove what was not chosen:
  - no server → delete `crates/server-core`, `crates/server-shell`
  - no program outside that the project controls or depends on → delete `crates/gate-core`, `crates/gate-shell`, `crates/gatekeeper`
  - no app → delete `crates/app-core`, `crates/bindings`, `crates/bindgen`, `apps/`
  - no android → delete `crates/bindgen`, `apps/android`; in `crates/bindings` remove the `uniffi` feature, its optional dependency, `setup_scaffolding!`, the `App` object and every `cfg_attr(feature = "uniffi", …)`, and make `default = []`
  - no web → delete `apps/web`; in `crates/bindings` remove the `web` feature, its optional dependencies, `src/web.rs` and every `cfg_attr(feature = "web", …)`
  - the web shell needs the server (its browser tests run `server-shell`): without a server, keep the shell and replace `e2e/` and the `webServer` entry in `playwright.config.ts` with a stub server of your own, or remove the browser tests and say so in the report
- Update `zdack.toml` (`crates = [...]`) to the remaining core crates. Keep `domain`, `testkit` and `core-probe` always.
- `crates/core-probe` links the core crates into one WebAssembly module that must import nothing. For a removed core crate, remove its dependency from the probe's `Cargo.toml` and its function and export from `src/lib.rs` (`server_core_write`/`server_core_read`, `app_core_step`, or `gate_core_step`); keep the probe's lint table and its glue (`mod wasm`) unchanged.
- If the user's toolchain lives in a dev shell (a `flake.nix`, `devbox.json`, `mise.toml`, a dev container), set `dev-shell` in the `[zdack]` table of `zdack.toml` (examples in its comment), so the hooks' checks run inside it. Ask if unsure.
- Keep `[zdack] version` in `zdack.toml` as the template has it: that is the installed zdack version, the one this project is aligned with. `/zdack:upgrade` compares against it later.
- Set package names/descriptions if the user wants their own names; keep the directory layout.
- Keep `AGENTS.md` (the project rules, read by Codex, Copilot CLI, OpenCode and Mistral Vibe) and the one-line `CLAUDE.md` and `GEMINI.md` that point to it.
- Make `scripts/verify.sh` executable. Initialize git if the directory is not a repository, with a `.gitignore` containing `/target` and `mutants.out*` (`apps/web` brings its own).

If stripping to a skeleton: reduce `spec.rs` files to the header comment, an empty `check_step` list and the `Decide`/`Update` type; reduce the state machines to a single `Noop` input; reduce the probe's exports to calls of what remains (every core crate keeps at least one export named after it); keep `testkit`, the lints and all tooling. Keep `domain` patterns (`Untrusted`, `Secret`, IDs, `NonEmpty`, `Cents`, `IdempotencyKey`) – they are the vocabulary.

## 3. Verify

Run `scripts/verify.sh`. In a draft it ends with "UNREVIEWED SPECIFICATION", which is expected. It must be green before the first line of business logic. If a tool is missing, name it and leave the installing to the user: the zdack README, "Requirements" (https://github.com/zdrng/zdack#requirements), lists what each mode needs, and `zdack doctor` shows what is there.

## 4. Report

- the layout created and what each crate is for (one line each)
- tool status
- that the project is a draft: what that means (no approvals while drafting, not releasable), and that `/zdack:promote` ends it with one review
- next step: describe the first feature with `/zdack:spec`
