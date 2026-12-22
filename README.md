# zdack

**Correct by construction, for software written by AI.**

zdack makes an AI coding agent build applications whose rules are enforced by the Rust compiler, an exhaustive model checker and a symbolic prover, instead of by code review. You decide what it should do. The machines check the code against that.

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

**The `zdack` command.** Put it on your PATH; how is your choice (package managers may follow). From source, with Rust: `cargo install --locked --path cli` in a clone of this repository (into `~/.cargo/bin`). `zdack --version` shows its version, `zdack doctor` in a project reports what it finds (its `zdack.toml`, the dev shell, the tools `verify.sh` needs) without installing anything, and `zdack verify [--quick|--full]` runs the project's `scripts/verify.sh` in its dev shell.

Every hook runs `zdack hook --expect-version <plugin version> <agent> <event>`. Without `zdack` on the PATH, at another version, or when it fails, the hook says so in one sentence: edits and shell commands the hooks watch are refused, the other hooks only warn. This holds only in a zdack project (a `zdack.toml` in the session's directory or above); in other repositories a missing `zdack` blocks nothing. So put `zdack` where your agent finds it (an agent started from an IDE or the desktop may not see `~/.cargo/bin`), and keep the plugin and `zdack` at the same version.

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
echo "export { default } from \"$HOME/.local/share/zdack/opencode/zdack.js\"" > ~/.config/opencode/plugins/zdack.js
```

Update with `git -C ~/.local/share/zdack pull`. The same line works in OpenCode 2.x and 1.x. An older install's `export { ZdackPlugin } …` works only in 1.x; OpenCode 2.x refuses it ("Plugin must export a default definition"), so zdack's hooks do not run there until you write the line above again.

**Mistral Vibe**

```
git clone https://github.com/zdrng/zdack ~/.vibe/plugins/zdack
```

Update with `git -C ~/.vibe/plugins/zdack pull`, then `/reload-plugins`.

### Requirements

You install these and put them on the PATH (or in the project's dev shell); zdack never installs or manages them, and `verify.sh` fails, naming the tool, when one it needs is missing. In this repository `nix develop` has all of them except Kani and `zdack` itself (`nix profile install github:zdrng/zdack` installs it from this flake).

- **The hooks:** `zdack`, at the plugin's version (above).
- **`scripts/verify.sh --quick`** (the stop gate): Rust stable with `rustfmt` and `clippy`.
- **`scripts/verify.sh`** (normal mode, the Definition of Done): also the `wasm32v1-none` target with a linker for it (`lld`), `wasm-tools`, and `cargo-deny`. Kani runs when it is installed and is reported as skipped otherwise.
- **`scripts/verify.sh --full`** (before merge): also `cargo-mutants`, `cargo-nextest` and Kani (with `cargo kani setup`).
- **A web shell** (`apps/web`), in every mode: Node 24, pnpm, `python3`, the `wasm32-unknown-unknown` target and `wasm-bindgen-cli` at the bridge crate's exact version; outside `--quick` also Playwright's Chromium.

## Commands

| Step | Claude Code, Copilot CLI, Gemini CLI, Vibe | OpenCode | Codex |
|---|---|---|---|
| Create a project from the template, green from the first minute | `/zdack:new [dir] [shells]` | `/zdack-new` | skill `new` |
| Specification first: I/P/F/U/N properties, one round of questions about behaviour, types, red checks, teeth test | `/zdack:spec [feature]` | `/zdack-spec` | skill `spec` |
| Turn the red checks green: core, then shell, then bridge. Never touches the spec | `/zdack:feature [feature]` | `/zdack-feature` | skill `feature` |
| End a draft: the full checks, then one page of the assumptions made, riskiest first, as situations with a suggested answer; your answers become the approved specification | `/zdack:promote` | `/zdack-promote` | skill `promote` |
| Run the Definition of Done and fix causes, never symptoms | `/zdack:verify [--quick\|--full]` | `/zdack-verify` | skill `verify` |
| Find behaviour the spec does not pin down: mutation testing of the core, every surviving mutant becomes a property you approve or a justified equivalence | `/zdack:gaps [--in-diff base]` | `/zdack-gaps` | skill `gaps` |
| Turn a production log line into a core test, replayed with the build that wrote it; the verdict says code bug, missing property or not a bug | `/zdack:incident <log> [line \| what happened]` | `/zdack-incident` | skill `incident` |
| Score an existing project and write a phased migration plan; every phase ends green | `/zdack:review [focus]` | `/zdack-review` | skill `review` |
| Bring a zdack project up to the installed zdack version, one migration note at a time; every change ends green | `/zdack:upgrade [version]` | `/zdack-upgrade` | skill `upgrade` |

The main `zdack` skill loads for Rust work in any repository that contains a `zdack.toml`. In OpenCode the rules and the paths of all skills are added to the system prompt instead.

## Hooks

All hooks are silent outside repositories with a `zdack.toml`.

| Hook | Effect |
|---|---|
| Session start | Injects the compact rule set, and one line when the project's zdack version differs from the installed one (older: run `/zdack:upgrade`; newer: update zdack) |
| Spec protection | Nothing you approved in a `spec.rs` changes or disappears without your approval. A new property that leaves everything approved as it was needs none |
| Contract protection | The same for the contracts at functions (`kani::requires`, `kani::ensures`, `kani::modifies`) in any `.rs` file; ordinary code in the file is free |
| Rule protection | Edits to the rule files need your approval: `zdack.toml`, the Rust tools' configuration, the dev shell's definition, `scripts/verify.sh`, the lint/profile sections of any `Cargo.toml`, and a web shell's compiler, lint, page and browser-test settings. The full list is in the `zdack` skill (`skills/zdack/SKILL.md`, "The zdack hooks") |
| Quick check | After every Rust edit, clippy runs on the touched crate and errors go straight back to the agent |
| Stop gate | The agent cannot finish while `scripts/verify.sh --quick` is red (at most 3 attempts, then you are warned) |

**Toolchain in a dev shell.** The quick check and the stop gate run `cargo` and `scripts/verify.sh` in the agent's environment. If the toolchain exists only inside a dev shell (`nix develop`, devbox, mise, a container), say so in `zdack.toml`, and the hooks run every check through it:

```toml
[zdack]
dev-shell = ["nix", "develop", "-c"]   # a command prefix, as an array of words
```

`zdack.toml` is a rule file, so the setting changes only with your approval. A value the hooks cannot read, or a shell that cannot start, turns the stop gate red with the reason; it is never ignored.

**Contracts beside the code.** A small function can carry its contract (`kani::requires`, `kani::ensures`) where it stands. It is spec, so it is protected like `spec.rs`: adding one, changing or removing it asks you, while the code beside it changes freely. `verify.sh` reports a contract no harness checks and an assumption without a stated reason, with or without Kani.

**Programs you did not write.** What another program really does is found out, not assumed: the model check lets it do anything its interface allows, and a random attack runs against the real program and shrinks what it finds to a few actions. What remains taken for granted is a named `E…` with a test against a named version. The template's example has two surprises built in, and the attack finds both from general goals alone.

**Your decisions, not your proofreading.** zdack keeps a copy of each `spec.rs` as you approved it (`.zdack/approved`, committed with the project; only zdack writes there) and compares every edit with it, item by item. When an edit would change an approved item, or add something that can make the spec weaker (a wider footprint, a `D…`, an `X…`, an `INTENDED` note, a new kind of input), it is refused, zdack remembers exactly those items, and the agent asks you once about all of them, as situations instead of diffs. Reply **`zdack approve`** and exactly those items may change; any other version asks again. This is the same in every agent. `verify.sh` makes the same comparison, so it needs `zdack` on the PATH, in CI too.

**Draft mode.** For a proof of concept, send the message **`zdack draft`**. New spec content then needs no approval, and the agent writes every assumption it makes into `assumptions.md`. Types, the pure core, lints, the model check and all rule files stay as strict as ever, and so does everything you approved before; noninterference, Kani and mutation testing wait. A draft says UNREVIEWED SPECIFICATION in every report and cannot be released: `verify.sh --full` and CI fail. `/zdack:promote` runs all checks and shows you one page of questions; your message **`zdack promote`** then approves the spec and ends the draft. Only your own message switches the mode, and only when it is nothing but those two words. `/zdack:new` starts projects as drafts, since nothing in them is approved yet.

**How approval of rule files works.** Claude Code shows its own permission prompt. The other agents have no prompt a hook can open in every mode (Copilot CLI's turns into a plain refusal in `copilot -p`), so zdack refuses the edit and tells the agent to explain the change and ask you. If you agree, reply with **`zdack approve`**. The agent may then make exactly that change; the approval ends with that turn.

| | Claude Code | Codex | Copilot CLI | Gemini CLI | OpenCode | Mistral Vibe |
|---|---|---|---|---|---|---|
| Rules at session start | ✓ | ✓ | ✓ | ✓ | ✓ (system prompt) | ✓ |
| Spec protection | ✓ `zdack approve` | ✓ `zdack approve` | ✓ `zdack approve` | ✓ `zdack approve` | ✓ `zdack approve` | ✓ `zdack approve` |
| Rule protection | ✓ permission prompt | ✓ `zdack approve` | ✓ `zdack approve` | ✓ `zdack approve` | ✓ `zdack approve` | ✓ `zdack approve` |
| Quick check after Rust edits | ✓ | ✓ | ✓ | ✓ | ✓ | ✓ |
| Stop gate | ✓ | ✓ | ✓ (the final warning is shown as a hook warning) | ✓ | ✓ (2.x: the final warning comes through the agent, see "Honest limits") | ✓ |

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

`scripts/build.py` writes the version from `zdack.json` into every hook command (`--expect-version`) and into `[zdack] version` in `template/zdack.toml`. `cli/Cargo.toml` must carry the same version (`build.py` fails otherwise). The generated hook commands contain no paths: they find `zdack` on the PATH.

The hooks are `zdack hook <agent> <event>`. It reads each agent's own hook payload (tool names such as `Write`, `apply_patch`, `write_file`, `replace`, `edit`, `create`, `str_replace_editor`, `bash`, `run_shell_command`), decides once, and answers in that agent's output format. Set `ZDACK_LOG=/path/to/file` to record every payload an agent sends.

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
python3 -m unittest discover -s tests        # the hook engine per agent (ZDACK_ENGINE=path/to/zdack: the zdack CLI) and the generated hook commands (seconds)
python3 tests/e2e/run.py                     # the real agent CLIs against a scripted model
uv run --no-project --python 3.9 python -m unittest discover -s tests   # on the minimum Python
```

`scripts/build.py` and these tests need `python3` 3.9 or newer. The end-to-end suite runs a built `zdack`: `$ZDACK_BIN`, else `cli/target/release/zdack` (`cargo build --release --manifest-path cli/Cargo.toml`); it stops with that hint when there is none.

With Nix, `nix develop` gives a shell with everything these and the template's `scripts/verify.sh` need (Rust with the `wasm32v1-none` and `wasm32-unknown-unknown` standard libraries, `lld`, wasm-tools, cargo-deny, cargo-mutants, cargo-nextest, `wasm-bindgen-cli`, Node, pnpm, Playwright's browsers, Python, uv, actionlint), pinned by `flake.lock`. Kani is not in nixpkgs and therefore not included; once installed it runs inside this shell, which provides the `gcc` its CBMC backend needs. CI runs every check inside this shell, so it uses the same compiler as a local `nix develop`.

The end-to-end suite installs zdack into each agent the way this README says, points the agent at a local scripted model (`tests/e2e/mock_llm.py`), and checks six scenarios: rules arrive at session start, a change of an approved property is stopped and explained, `zdack approve` lets exactly that change through, a failing clippy reaches the model, a red `verify.sh` keeps the turn going three times, and without `zdack` on the PATH a spec edit is still stopped, the agent or the user is told why, and the turn ends. Against zdack 0.5.0 all six pass in Claude Code 2.1.354, Codex 0.179.0 and OpenCode 2.6.6; Mistral Vibe and Gemini CLI were not installed for this run (0.4.0 passed in Mistral Vibe 3.1.2). The suite drives OpenCode 2.x; the plugin's 1.x side passed all six in OpenCode 1.19.6 with the suite's earlier 1.x harness (the model reads a file before it edits it, and the temporary directory is allowed as an external directory). The Copilot CLI harness (offline, through `COPILOT_PROVIDER_BASE_URL`) has not been run yet. Agents that are not installed are skipped.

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
- The approved copy lies in the project. A determined process could change `spec.rs` and its copy together; both then show in the git diff, and that diff is where to look. The comparison covers `spec.rs` only: the code a property calls (`domain`, the model's own methods), the model-check world and `testkit` are not protected, so a check can still be weakened there.
- The comparison is about meaning only as far as syntax shows it: it treats whatever it cannot show to be harmless as a change, so it sometimes asks about a harmless one. A new property that is wrong but passes joins the approved spec without a question; `.zdack/approved/UNREVIEWED.md` lists these.
- The hooks run whichever `zdack` comes first on the PATH and trust it completely; only that program checks its version. Another program with that name, or a stub an agent writes into a PATH directory, turns every check off. `command -v zdack` shows which one runs.
- Without a working `zdack`, edits are refused but the end of a turn is not: the stop gate only warns. In Copilot CLI an error inside `zdack hook` itself lets the call through, because it exits 0 there.
- The hook commands are written for POSIX shells; Copilot CLI's PowerShell hooks have their own. Gemini CLI on Windows runs hooks in PowerShell, which cannot parse them; the failed hook only warns there, so on Windows zdack protects nothing in Gemini CLI: edits of `spec.rs` and the rule files go through and the stop gate does not run. Windows is untested.
- Shells, HTTP/DB/UI libraries, the FFI layer, the compiler and the OS are not proven. zdack keeps shells thin so they can be reviewed by eye.
- OpenCode 2.x gives a server plugin no way to show you a notice (no toast, and a message added to the session either continues the turn or holds up `opencode run`). So zdack's warnings there reach you through the agent: it is asked, in its system prompt, to pass them on. A warning from the stop gate (still red after 3 attempts, or zdack could not run) comes with the agent's next request in that session, that is after your next prompt. Refused tool calls are told to the agent directly, as in every agent. The stop gate's hook (`experimental.idle`) is marked experimental in OpenCode 2.x and may change.
- In OpenCode 2.x the tools a Code Mode `execute` program calls pass through zdack's hook one by one, as direct calls do (checked in 2.3.0, where the built-in file and shell tools are not available inside Code Mode at all).
- The end-to-end suite runs the agents headless against a scripted model. Interactive surfaces were not exercised: Claude Code's permission dialog, the OpenCode 1.x toasts, the OpenCode commands (`/zdack-spec` …; in OpenCode 2.3.0 one was run through the server API, not the TUI) and the Gemini CLI commands (`/zdack:spec` …), whose files follow the documented format. Windows is untested.
- The Kotlin/Compose sample is a starting point. `verify.sh` builds the bridge and generates the Kotlin bindings, but it does not compile the Android app.
- The web shell is compiled, linted and tested in a browser by `verify.sh`, but React, the browser and the page's layout and accessibility are not proven. Its Content Security Policy comes as a meta tag on the built page; the server that serves the page in production has to send it as a header (with `frame-ancestors`), which the template does not do. The browser tests run Chromium only.
- The Kani harnesses are part of the template, twenty in all: seventeen value-level lemmas and three that check a function's contract (`issue_id` and `advance` in `server-core`, `issue_request` in `app-core`; written, not proven yet: they have not run under Kani). The lemmas: the `Cents` arithmetic in `domain`; the ID counter, the authority rules (only the owner can mutate a todo, a guest can only log, a view never contains a foreign todo), a foreign todo telling nothing, the journal claim, the completed and the reopened todo, and the key-reuse rule in `server-core`; the request counter and the request order in `app-core`. They run in `verify.sh` when Kani is installed and are mandatory with `--full`. The first fourteen ran green with Kani 0.68.0 on macOS (aarch64) in the dev shell, on an earlier version of the core; the three added later (the reopened todo, the key-reuse rule, the request order) have not run under Kani yet. None has run on Linux, and CI does not install Kani. Kani proves value-level lemmas only: whole state-machine steps over `BTreeMap` state took 20 minutes or more and over 6 GB per harness under Kani, so they stay with the model checker.
- Programs outside: an `E…` is assumed and tested against one version, never proven. The attack finds only what its actions trigger and its judge can observe; a goal nobody stated stays unfound.
- "No panics" is a rule for the core's own source, enforced by lints. It is not a proof about the binary: the compiled core still contains the standard library's panic paths (`BTreeMap`, sorting, growing a `Vec`), believed unreachable. `verify.sh` lists the functions that have one (`target/core-panics.txt`), as a report.
- A function contract is compared with the approved one by its text. The functions it calls and the harness that checks it are not protected, only that the harness exists. Contracts produced by a macro are not seen. Shell commands are refused by the name of the file they write; what slips past is found by `verify.sh`.
- "The core imports nothing" is a fact about one WebAssembly build of the core, covering the code its probe's exports reach (every entry point the shells use, kept in step by hand; the core crates themselves are checked against `zdack.toml`). It shows that this code has no way to call the outside; it says nothing about the native build the shells link, about the shells, or about what the core computes.
- The model checker is exhaustive only within its bounds. Boundary tests and Kani cover what the small world cannot reach. Vacuity and coverage are bounded the same way, and the catalogue's lenses find only the kinds of surprise they look for.
- Mutation testing shows that the tests and the spec notice the changes cargo-mutants makes (operators, conditions, return values, match arms, struct fields), not every possible change: code added beside the intended one is found by the frame properties, not by mutants. An equivalence in `.cargo/mutants.toml` is a reviewed claim, not a proof.
- Noninterference covers what the core tells a user. Timing, response sizes, headers and log lines are the shell's and unproven.

## Roadmap

`/zdack:prove` (lift a property to Kani), `/zdack:shell` (add a shell with recorded-contract tests), `/zdack:deps` (dependency admission), `/zdack:report` (guarantee report), client event logs that `/zdack:incident` can replay through `app-core`, a Leptos web profile, and a with/without benchmark.

## License

MIT
