# zdack

**Correct by construction, for software written by AI.**

zdack makes an AI coding agent build applications whose rules are enforced by the Rust compiler, an exhaustive model checker and a symbolic prover, instead of by code review. You read the specification. The machines check the code against it.

Prompt-only rule sets can be ignored by an agent. zdack's rules cannot: the core cannot do I/O because it is `no_std` (and compiled to WebAssembly it imports nothing, which `verify.sh` checks), a guest cannot create a todo because the type does not exist, and the agent cannot finish while the checks are red because a hook refuses.

It works in six agents: **Claude Code, Codex, GitHub Copilot CLI, Gemini CLI, OpenCode and Mistral Vibe**. One set of skills, one `zdack` command that runs the hooks, a thin adapter per agent.

## What you get

- **A Rust core per side** (`server-core`, `app-core`): pure, total state machines with no I/O, no panics and no runtime dependencies. Every read and every write goes through the core (complete mediation): a shell cannot construct an event, change the state or read it, and queries are core functions with their own spec properties. Decision and commit are atomic by construction: the state lives in a core-owned ledger, `decide` only ever sees `&State`, and a decision can be committed only by the transaction it was made in; the persisted journal comes back only through a restore that decides every entry again. The request log is replayable: every line holds what the core received and answered, as data, and `server-shell replay` reruns it through the same commit path and stops at the first line the core decides differently; `--emit-test` turns that line into a core test.
- **A specification per core** (`spec.rs`): invariants (I), safety (P), progress (F), frame (U: every step changes only what it names, nothing else) and noninterference (N: what one user is told never depends on another user's data, compared over two runs; every flow that remains is a named declassification, D) as executable predicates. A model checker visits every reachable state of a small world, and a *teeth test* proves that the spec rejects deliberately broken implementations. The spec itself is checked too: a property whose premise never holds in that world (vacuous) fails the check, every kind of input must reach every kind of outcome the spec does not rule out, and a catalogue shows you the shortest trace to every outcome and asks you, yes or no, about behaviour the spec allows that you may not have meant.
- **A shared vocabulary** (`domain`): `Untrusted<T>`, `Secret<T>`, one ID type per entity, `NonEmpty<T>`, `Cents`, `IdempotencyKey`, all with property tests and compile-fail tests.
- **Thin shells:** an axum HTTP server, and one bridge for two UI shells that only render the `Screen` the core returns and execute the effects it asks for: Kotlin/Compose on Android (UniFFI), and TypeScript/React on the web, where the same `app-core` runs as WebAssembly and the TypeScript compiles against types generated from Rust. The web shell is checked with the strictest TypeScript settings, typescript-eslint's strictest rules (with teeth), a Content Security Policy with Trusted Types, and browser tests against the real server and both cores.
- **Strict tooling:** a lint set that forbids panics, unchecked arithmetic, `as` casts, wildcard matches and `#[allow]`; cargo-deny; Kani harnesses; mutation testing; one `scripts/verify.sh` as the Definition of Done.
- **Hooks that enforce it** in every supported agent (see below).

## Install

zdack has two parts: the **plugin** for your agent (skills, hook configuration, template), installed below per agent, and the **`zdack` command**, which every hook runs. You install the command yourself and put it on the PATH; the plugin never downloads, builds or installs it.

**The `zdack` command.** Two ways today:

- A release archive from [GitHub Releases](https://github.com/zdrng/zdack/releases): `zdack-<version>-<target>.tar.gz` for Linux (x86_64, aarch64; static) and macOS (x86_64, aarch64). Check it against `SHA256SUMS` (and, with the GitHub CLI, `gh attestation verify <archive> --repo zdrng/zdack`), unpack it and move `zdack` into a directory on your PATH.
- From source, with Rust: `cargo install --locked --path cli` in a clone of this repository (into `~/.cargo/bin`).

How it reaches your PATH is your choice; package managers (Homebrew, a Nix flake, the AUR) may follow. `zdack --version` shows the version, and `zdack doctor` in a project reports what it finds (its `zdack.toml`, the dev shell, the tools `verify.sh` needs) without installing anything.

**Keep the versions equal.** Every hook runs `zdack hook --expect-version <plugin version> …`. A `zdack` of another version refuses to run and names both versions; update the one that is behind. Without `zdack` on the PATH every hook refuses with "zdack is not installed …" and exit code 2 instead of letting anything through, in every repository (OpenCode: only in zdack projects). What each agent then does is under "Hooks".

Projects need Rust (stable); the web shell also Node 24, pnpm, `wasm-bindgen-cli` (the bridge crate's exact version) and Playwright's Chromium (the Nix dev shell has them all). Optional: `cargo install --locked cargo-deny cargo-mutants cargo-nextest kani-verifier && cargo kani setup`.

**Claude Code**

```
/plugin marketplace add zdrng/zdack
/plugin install zdack@zdack
```

**Codex**

```
codex plugin marketplace add zdrng/zdack
codex plugin add zdack@zdack
```

Then start `codex`, open `/hooks` and trust the five zdack hooks. Codex runs no plugin hook you have not reviewed.

**GitHub Copilot CLI**

```
copilot plugin marketplace add zdrng/zdack
copilot plugin install zdack@zdack
```

Update with `copilot plugin update zdack`.

**Gemini CLI**

```
gemini extensions install https://github.com/zdrng/zdack
```

**OpenCode**

```
git clone https://github.com/zdrng/zdack ~/.local/share/zdack
mkdir -p ~/.config/opencode/plugins
echo "export { ZdackPlugin } from \"$HOME/.local/share/zdack/opencode/zdack.js\"" > ~/.config/opencode/plugins/zdack.js
```

Update with `git -C ~/.local/share/zdack pull`.

**Mistral Vibe**

```
git clone https://github.com/zdrng/zdack ~/.vibe/plugins/zdack
```

Update with `git -C ~/.vibe/plugins/zdack pull`, then `/reload-plugins`.

## Commands

| Step | Claude Code, Copilot CLI, Gemini CLI, Vibe | OpenCode | Codex |
|---|---|---|---|
| Create a project from the template, green from the first minute | `/zdack:new [dir] [shells]` | `/zdack-new` | skill `new` |
| Specification first: I/P/F/U/N properties you approve, the catalogue's questions answered, types, red checks, teeth test | `/zdack:spec [feature]` | `/zdack-spec` | skill `spec` |
| Turn the red checks green: core, then shell, then bridge. Never touches the spec | `/zdack:feature [feature]` | `/zdack-feature` | skill `feature` |
| Run the Definition of Done and fix causes, never symptoms | `/zdack:verify [--quick\|--full]` | `/zdack-verify` | skill `verify` |
| Find behaviour the spec does not pin down: mutation testing of the core, every surviving mutant becomes a property you approve or a justified equivalence | `/zdack:gaps [crate \| --in-diff base]` | `/zdack-gaps` | skill `gaps` |
| Turn a production log line into a core test, replayed with the build that wrote it; the verdict says code bug, missing property or not a bug | `/zdack:incident <log> [line \| what happened]` | `/zdack-incident` | skill `incident` |
| Score an existing project and write a phased migration plan; every phase ends green | `/zdack:review [focus]` | `/zdack-review` | skill `review` |
| Bring a zdack project up to the installed zdack version, one migration note at a time; every change ends green | `/zdack:upgrade [version]` | `/zdack-upgrade` | skill `upgrade` |

The main `zdack` skill loads for Rust work in any repository that contains a `zdack.toml`. In OpenCode the rules and the paths of all skills are added to the system prompt instead.

## Hooks

All hooks are silent outside repositories with a `zdack.toml`.

| Hook | Effect |
|---|---|
| Session start | Injects the compact rule set, and one line when the project's zdack version differs from the installed one (older: run `/zdack:upgrade`; newer: update zdack) |
| Spec protection | Any edit to a `spec.rs` needs your approval, including edits through shell commands and patches |
| Rule protection | Edits to `zdack.toml`, `clippy.toml`, `deny.toml`, `.cargo/mutants.toml`, `scripts/verify.sh` or the lint/profile sections of any `Cargo.toml` need your approval, and in a web shell edits to `tsconfig.json`, `eslint.config.js`, `vite.config.ts` (its Content Security Policy), `playwright.config.ts`, `pnpm-workspace.yaml` and the lint teeth in `teeth/` |
| Quick check | After every Rust edit, clippy runs on the touched crate and errors go straight back to the agent |
| Stop gate | The agent cannot finish while `scripts/verify.sh --quick` is red (at most 3 attempts, then you are warned) |

**Toolchain in a dev shell.** The quick check and the stop gate run `cargo` and `scripts/verify.sh` in the agent's environment. If the toolchain exists only inside a dev shell (`nix develop`, devbox, mise, a container), say so in `zdack.toml`, and the hooks run every check through it:

```toml
[zdack]
dev-shell = ["nix", "develop", "-c"]   # a command prefix, as an array of words
```

`zdack.toml` is a rule file, so the setting changes only with your approval. A value the hooks cannot read, or a shell that cannot start, turns the stop gate red with the reason; it is never ignored.

**How approval works.** Claude Code shows its own permission prompt. The other agents have no prompt a hook can open in every mode (Copilot CLI's turns into a plain refusal in `copilot -p`), so zdack refuses the edit and tells the agent to explain the change and ask you. If you agree, reply with **`zdack approve`**. The agent may then make exactly that change; the approval ends with that turn.

| | Claude Code | Codex | Copilot CLI | Gemini CLI | OpenCode | Mistral Vibe |
|---|---|---|---|---|---|---|
| Rules at session start | ✓ | ✓ | ✓ | ✓ | ✓ (system prompt) | ✓ |
| Spec and rule protection | ✓ permission prompt | ✓ `zdack approve` | ✓ `zdack approve` | ✓ `zdack approve` | ✓ `zdack approve` | ✓ `zdack approve` |
| Quick check after Rust edits | ✓ | ✓ | ✓ | ✓ | ✓ | ✓ |
| Stop gate | ✓ | ✓ | ✓ (the final warning is shown as a hook warning) | ✓ | ✓ in the TUI and server; not in `opencode run` | ✓ |

**Without zdack, or with another version.** The hooks are `zdack hook --expect-version <version> <agent> <event>`. When `zdack` is not on the PATH, the hook command prints one sentence saying so (with a link to "Install") and exits with code 2; a `zdack` of another version does the same with its own sentence. No protection is dropped silently:

| | Claude Code | Codex | Copilot CLI | Gemini CLI | OpenCode | Mistral Vibe |
|---|---|---|---|---|---|---|
| Edit or shell command (pre-tool) | refused, the agent reads why | refused | refused | refused, the agent reads why | refused, the agent reads why | refused (a `strict` hook), the agent reads why |
| Your prompt | – | blocked | reported as a failed hook | blocked | error notice | warning |
| After an edit | the agent reads it | the agent reads it | reported as a failed hook | the agent reads it | appended to the tool output | warning |
| End of turn | refused on every attempt | the turn continues on every attempt | warning | the answer is rejected and retried | error notice | warning |
| Session start | shown to you | reported as a failed hook | reported as a failed hook | warning | in the system prompt and an error notice | warning |

## How it is built

One source, generated adapters. Edit the sources, then run `python3 scripts/build.py`; CI fails when a generated file is stale (`python3 scripts/build.py --check`).

```
zdack.json              name, version, commands                   (source)
rules.md                the compact rule set                      (source)
cli/                    the zdack command: hook, verify, doctor   (source, its own Cargo workspace)
skills/                 the skills                                (source)
template/               the reference project                     (source)
opencode/zdack.js       the OpenCode plugin, reads the sources at runtime

gemini-extension.json   ┐
hooks/hooks.json        │ the repository root is a Gemini CLI extension
commands/zdack/*.toml   ┘
plugin.json             ┐ … and a Mistral Vibe plugin
ai.mistral.vibe/        ┘
plugin/                 a self-contained Claude Code, Codex and Copilot CLI plugin
.claude-plugin/         Claude Code and Copilot CLI marketplace → plugin/
.agents/plugins/        Codex marketplace → plugin/
```

`scripts/build.py` writes the version from `zdack.json` into every hook command (`--expect-version`) and into `[zdack] version` in `template/zdack.toml`. `cli/Cargo.toml` carries the same version. The generated hook commands contain no paths: they find `zdack` on the PATH.

The hooks are `zdack hook <agent> <event>`. It reads each agent's own hook payload (tool names such as `Write`, `apply_patch`, `write_file`, `replace`, `edit`, `create`, `str_replace_editor`, `bash`, `run_shell_command`), decides once, and answers in that agent's output format. Set `ZDACK_LOG=/path/to/file` to record every payload an agent sends.

**Releases.** Bump the version in `zdack.json` and `cli/Cargo.toml` together, then push the tag `v<version>`. `.github/workflows/release.yml` checks that the tag and both files agree, builds `zdack` for Linux (musl, static) and macOS on x86_64 and aarch64, and creates a draft release with the archives, `SHA256SUMS` and build provenance attestations, to be checked and published by hand.

## Versions and migration notes

`/zdack:new` copies the template once; afterwards a project goes its own way. Its `zdack.toml` records the zdack version it is aligned with (`[zdack] version`; a project without it counts as 0.2.0, the first published version), and the session-start hook says when the installed zdack is newer or older. `/zdack:upgrade` brings a project forward: there is deliberately no migration script or codemod, because projects diverge too much. The agent reads the Markdown migration notes of every version between the project's and the installed one (`skills/upgrade/migrations/<version>.md`, shipped with every adapter) and applies them oldest first, one change at a time, each ending with `scripts/verify.sh` green.

**Rule for maintainers:** every change to the template, `rules.md` or the patterns and references that existing projects should adopt adds a section to the migration note of the version being prepared (create `skills/upgrade/migrations/<next version>.md` with the first such change, and bump `zdack.json` in the same release). Each section says:

- **What and why** – the change and the reason;
- **Already there?** – concrete things to look for, so a project that adopted it in its own form is recognized;
- **Steps** – for a project that diverged from the template, with pointers to the template files and references to read;
- **Protected files** – which ones it touches (they go through the normal approval flow);
- **Done when** – `scripts/verify.sh` green, plus anything to observe.

Upkeep that only the template itself needed (re-blessed compile-fail fixtures for a new compiler, a lockfile bump) is advice at the end of the note, not a section.

## Tests

```
python3 -m unittest discover -s tests        # the hooks: every agent's payloads and outputs (seconds)
python3 tests/e2e/run.py                     # the real agent CLIs against a scripted model
uv run --no-project --python 3.9 python -m unittest discover -s tests   # on the minimum Python
```

`python3` (3.9 or newer) is needed only for working on zdack itself: `scripts/build.py` and these tests. Users of the plugin need the `zdack` command, not Python. The end-to-end suite runs a built `zdack`: `$ZDACK_BIN`, else `cli/target/release/zdack` (`cargo build --release --manifest-path cli/Cargo.toml`); it stops with that hint when there is none.

With Nix, `nix develop` gives a shell with everything these and the template's `scripts/verify.sh` need (Rust with the `wasm32v1-none` and `wasm32-unknown-unknown` standard libraries, `lld`, wasm-tools, cargo-deny, cargo-mutants, cargo-nextest, `wasm-bindgen-cli`, Node, pnpm, Playwright's browsers, Python, uv, actionlint), pinned by `flake.lock`. Kani is not in nixpkgs and therefore not included; once installed (`cargo install --locked kani-verifier && cargo kani setup`) it runs inside this shell, which provides the `gcc` its CBMC backend needs. CI runs every check inside this shell, so it uses the same compiler as a local `nix develop`.

The end-to-end suite installs zdack into each agent the way this README says, points the agent at a local scripted model (`tests/e2e/mock_llm.py`), and checks six scenarios: rules arrive at session start, a spec edit is stopped and explained, `zdack approve` lets exactly one change through, a failing clippy reaches the model, a red `verify.sh` keeps the turn going three times, and without `zdack` on the PATH a spec edit is still stopped, the agent or the user is told why, and the turn ends. The first five passed against Claude Code 2.1.337, Codex 0.174.0, Gemini CLI 0.72.1, OpenCode 1.19.6 and Mistral Vibe 3.2.1 when the hooks were a Python script, and again with the generated `zdack hook` commands against Claude Code 2.1.325, Codex 0.169.0 and Mistral Vibe 3.1.2, through a stand-in `zdack` that runs that script; not yet with the Rust `zdack`. The Copilot CLI harness (offline, through `COPILOT_PROVIDER_BASE_URL`) has not been run yet. Agents that are not installed are skipped.

## The verification ladder

| Level | Tool | Guarantee |
|---|---|---|
| Types | rustc, capabilities, witnesses, typestate, trybuild | invalid states are unrepresentable |
| Strictness | clippy lint set, `no_std` cores | no panics, no silent overflow, no hidden inputs |
| Binary purity | the cores as one `wasm32v1-none` module (`crates/core-probe`), wasm-tools | the compiled core and its dependencies import nothing: no way to a clock, randomness, files, the network or the environment |
| Model checking | `testkit::explore`, `testkit::noninterference` + teeth tests | every state of a small world, and every pair of states one user cannot tell apart; the spec has teeth |
| Spec validation | `testkit::survey`, each core's catalogue | no property is vacuous (each one applied at least once), every input kind × outcome kind is reached or ruled out by a named `X…`, and what the spec allows but may not be intended is shown to you as yes/no questions |
| Properties | proptest | parsers and arithmetic for random inputs |
| Symbolic | Kani | all values of a type (bounded loops) |
| Test quality | cargo-mutants, `/zdack:gaps` | every mutant cargo-mutants makes in a core crate is caught by a test or the spec, rejected by the compiler, or a reviewed equivalence |
| Supply chain | cargo-deny | advisories, licenses, sources |

## Honest limits

- The hooks are guard rails for a cooperative agent, not a sandbox. They catch direct edits, patches and the common shell writes; a determined process can still find another way.
- The plugin does not install, update or pin the `zdack` command; that is yours. A missing or mismatched `zdack` stops the hooks visibly, but also everywhere: every agent then refuses every edit and shell command the hooks watch, in every repository (OpenCode only in zdack projects), Codex and Gemini CLI also every prompt, and in Claude Code (observed), Codex and Gemini CLI (their documented behaviour) the end of every turn is refused again and again, so a turn runs until you interrupt it. Install or update `zdack` before you use the plugin.
- The check for a missing `zdack` is written for POSIX shells (sh, bash, zsh). Copilot CLI's PowerShell hooks have their own; Gemini CLI on Windows runs hooks in PowerShell, where it does not work. Windows is untested. Of the table under "Hooks" for a missing `zdack`, these were observed: Claude Code (edit refused, end of turn refused again and again), Codex (session start failed, prompt blocked; headless, it prints only "Blocked", not the sentence), Mistral Vibe (edit refused) and OpenCode's plugin code on its own; the rest follows the agents' documentation.
- Shells, HTTP/DB/UI libraries, the FFI layer, the compiler and the OS are not proven. zdack keeps shells thin so they can be reviewed by eye.
- The end-to-end suite runs the agents headless against a scripted model. Interactive surfaces were not exercised: Claude Code's permission dialog, the OpenCode TUI notice when the stop gate gives up, and the Gemini CLI commands (`/zdack:spec` …), whose files follow the documented format. Windows is untested.
- `opencode run` exits as soon as the session is idle, before the stop gate can send the agent back. In the TUI and in `opencode serve` the gate works.
- The Kotlin/Compose sample is a starting point. `verify.sh` builds the bridge and generates the Kotlin bindings, but it does not compile the Android app.
- The web shell is compiled, linted and tested in a browser by `verify.sh`, but React, the browser and the page's layout and accessibility are not proven. Its Content Security Policy comes as a meta tag on the built page; the server that serves the page in production has to send it as a header (with `frame-ancestors`), which the template does not do. The browser tests run Chromium only.
- The Kani harnesses are part of the template: the `Cents` arithmetic in `domain`, the ID counter, the authority rules (only the owner can mutate a todo, a guest can only log, a view never contains a foreign todo), a foreign todo telling nothing, the journal claim and the completed todo in `server-core`, and the request counter in `app-core`, fourteen harnesses that finish in seconds. They run in `verify.sh` when Kani is installed and are mandatory with `--full`. They ran green with Kani 0.68.0 on macOS (aarch64) in the dev shell; not yet on Linux, and CI does not install Kani. Kani proves value-level lemmas only: whole state-machine steps over `BTreeMap` state took 20 minutes or more and over 6 GB per harness under Kani, so they stay with the model checker.
- "The core imports nothing" is a fact about one WebAssembly build of the core, covering the code its probe's exports reach (every entry point the shells use, kept in step by hand; the core crates themselves are checked against `zdack.toml`). It shows that this code has no way to call the outside; it says nothing about the native build the shells link, about the shells, or about what the core computes.
- The model checker is exhaustive only within its bounds. Boundary tests and Kani cover what the small world cannot reach. Vacuity and coverage are bounded the same way, and the catalogue's lenses find only the kinds of surprise they look for.
- Mutation testing shows that the tests and the spec notice the changes cargo-mutants makes (operators, conditions, return values, match arms, struct fields), not every possible change: code added beside the intended one is found by the frame properties, not by mutants. An equivalence in `.cargo/mutants.toml` is a reviewed claim, not a proof.
- Noninterference covers what the core tells a user. Timing, response sizes, headers and log lines are the shell's and unproven.

## Roadmap

`/zdack:prove` (lift a property to Kani), `/zdack:shell` (add a shell with recorded-contract tests), `/zdack:deps` (dependency admission), `/zdack:report` (guarantee report), client event logs that `/zdack:incident` can replay through `app-core`, a Leptos web profile, and a with/without benchmark.

## License

MIT
