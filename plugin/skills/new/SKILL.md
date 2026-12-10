---
name: new
description: Create a new zdack project (Rust core + chosen shells) from the zdack template, green from the first minute.
disable-model-invocation: true
argument-hint: "[directory] [shells: server, android]"
---

# zdack: new project

Arguments: $ARGUMENTS
(If the line above still shows a placeholder, use what the user asked for in their message.)

The template ships with zdack: `template/` in the zdack installation, i.e. `../../template` relative to this skill's folder. It is a complete, verified example (a todo app with server, app core, bridge and Android shell) that doubles as the starting point.

## 1. Decide the shape

If not given in the arguments, ask once:
- target directory and project name
- which parts: **server** (`server-core` + `server-shell`), **app** (`app-core` + `bindings` + `bindgen` + `apps/android`), or both
- keep the todo example as a working reference to replace step by step (recommended), or strip it to an empty skeleton

## 2. Copy

- Copy the template into the target directory, excluding `target/` and `mutants.out*`.
- Remove what was not chosen:
  - no server → delete `crates/server-core`, `crates/server-shell`
  - no app → delete `crates/app-core`, `crates/bindings`, `crates/bindgen`, `apps/`
- Update `zdack.toml` (`crates = [...]`) to the remaining core crates. Keep `domain` and `testkit` always.
- Keep `[zdack] version` in `zdack.toml` as the template has it: that is the installed zdack version, the one this project is aligned with. `/zdack:upgrade` compares against it later.
- Set package names/descriptions if the user wants their own names; keep the directory layout.
- Keep `AGENTS.md` (the project rules, read by Codex, Copilot CLI, OpenCode and Mistral Vibe) and the one-line `CLAUDE.md` and `GEMINI.md` that point to it.
- Make `scripts/verify.sh` executable. Initialize git if the directory is not a repository, with a `.gitignore` containing `/target` and `mutants.out*`.

If stripping to a skeleton: reduce `spec.rs` files to the header comment, an empty `check_step` list and the `Decide`/`Update` type; reduce the state machines to a single `Noop` input; keep `testkit`, the lints and all tooling. Keep `domain` patterns (`Untrusted`, `Secret`, IDs, `NonEmpty`, `Cents`, `IdempotencyKey`) – they are the vocabulary.

## 3. Verify

Run `scripts/verify.sh`. It must be green before the first line of business logic. Note which tools are missing (`cargo-deny`, Kani, `cargo-mutants`) and give the install commands.

## 4. Report

- the layout created and what each crate is for (one line each)
- tool status
- next step: describe the first feature with `/zdack:spec`
