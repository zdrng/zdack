---
name: zdack
description: Use for any Rust work in a project with a zdack.toml, or when the user wants correct-by-construction code. Rust core (types, spec, model checking, Kani) with thin shells (HTTP, Kotlin/Compose, web).
---

# zdack – correct by construction

zdack builds applications where a human reads **only the specification**. Whether the code satisfies it is decided by the compiler, the model checker and the provers – not by a code review.

In this order:
1. **Invalid states are unrepresentable** (types).
2. **What cannot be represented needs no check.** What still needs checking is an executable property in `spec.rs`.
3. **Every property is checked by a machine**, for *all* inputs where possible.

Speed is secondary. More types, more code and longer builds beat a single possible invalid state.

## The shape of every zdack project

```
zdack.toml               marks the project; the zdack version, the core crates (hooks activate only here)
crates/
  domain/                shared types: one definition of every rule        (core: no_std)
  server-core/           server state machine: decide/apply + spec          (core: no_std)
  app-core/              app state machine: update/view + spec               (core: no_std)
  server-shell/          HTTP + storage around server-core. No decisions.
  bindings/              the bridge: app-core → Kotlin/Swift (UniFFI) and TypeScript (wasm-bindgen). No decisions.
  bindgen/               build-time tool that generates the Kotlin/Swift code
  testkit/               model checker (dev-dependency only)
  core-probe/            every core crate in one WebAssembly module (not shipped, never run)
apps/android/            Kotlin/Compose shell: renders the Screen, runs effects
apps/web/                TypeScript/React shell on the same app-core as WebAssembly
scripts/verify.sh        Definition of Done
```

- **The core is always Rust.** Core crates are `#![cfg_attr(not(test), no_std)]`, have no runtime dependencies except other core crates, and contain all business logic.
- **The core can do no I/O, checked twice.** At the source: `no_std`, no dependencies outside `allowed-deps`, `unsafe` forbidden (`verify.sh`, "Core purity"). In the binary: `crates/core-probe` links every core crate into one WebAssembly module for `wasm32v1-none`, which must have **zero imports** (`verify.sh`, "Core imports nothing"): in WebAssembly every way out (clock, randomness, files, network, environment, a logger) is an import. It covers only the code the probe's exports reach: **a new public entry point of a core crate gets a call in `core-probe`**, and a new core crate a dependency and an export named after it (`verify.sh` checks both against `zdack.toml`). What it shows and what not: `references/tooling.md`, "The core imports nothing".
- **Shells are free to choose** (axum, Compose, React, Leptos …) and stay dumb: parse input, call the core, render output, execute effects.
- **Server core:** `decide(&State, &Envelope) -> Result<Accepted, Error>` (read-only; `Accepted::Now(events)` or a retry's `Accepted::Retry(original outcome)`) and `apply(State, &Event) -> State` (by value) for writes, `query(&State, &QueryEnvelope) -> Result<View, QueryError>` for reads. All three are crate-private: shells hold a core-owned `Ledger` and write through `ledger.transact(|tx| { let d = tx.decide(&env); tx.commit(d, record) })`, read through `ledger.query(&q, record)`, and start with `Ledger::restore(journal)`.
- **App core (Elm-style):** `update(Model, &Event) -> (Model, Vec<Effect>)` and `view(&Model) -> ViewModel`. Effects (HTTP calls) are **data**; the shell executes them and sends the result back as an event.
- **The bridge** exposes exactly three things to a UI: events in, a plain `Screen` record out, effects to execute. Rules are never duplicated in Kotlin or TypeScript: the shell asks the core.

The reference implementation is the template that ships with zdack: `template/` in the zdack installation, i.e. `../../template` relative to this skill's folder. When unsure how something is meant, read it there.

## References (read when needed)

- `references/patterns.md` – every pattern with code that compiles under the zdack lints. **Read before writing the first domain type.**
- `references/bridge.md` – the core ↔ shell protocol and how to add an event, an effect or a screen field.
- `references/shell-kotlin.md` – rules for the Kotlin/Compose shell.
- `references/shell-web.md` – rules for the TypeScript/React shell: the bridge as WebAssembly, strict TypeScript and lints, the Content Security Policy, dependencies.
- `references/outside.md` – programs the project does not control: `Observed`/`Requested`, the hostile world, `E…` with evidence, the attack on the real program. **Read before talking to one.**
- `references/tooling.md` – verification ladder, tools, maturity, installation.
- `references/operations.md` – logging, replay, audit trail, transactions and external systems.

## Hard rules

**Always**
- **Every read and every write goes through the core** (complete mediation). Writes through `decide`/`apply`, reads through `query`; both take their authority from the same capabilities and witnesses. `State` has private fields, no public getters and a redacted `Debug`; `Event` is sealed by its type (`pub struct Event(EventKind)`, private field), so a shell cannot forge one, whatever variants are added; views are built only by the core. With a database the core says what to load (`needs`) and checks every returned row again (`answer`). See pattern 19 in `references/patterns.md`.
- **Decision and commit are atomic by construction** (pattern 20). `decide` is read-only (`&State` or `&Facts`, never `&mut`); state changes only by applying events by value, inside the core; exclusivity lives only at the commit boundary: a transaction (`Tx<'tx>`) is the only holder of `&mut`, its `Decision<'tx>` carries an invariant brand, and only the same transaction commits it, consuming both. The journal entry is persisted before the events are applied, and a stored journal comes back only through `Ledger::restore`, which decides every entry again. With a database, facts are loaded and events written only through the same transaction; whether the database isolates it is tested, not proven.
- Domain values are newtypes with a private field, created only by parsing `Untrusted<T>` (or `nutype` for standard cases).
- One ID type per entity (`UserId`, `TodoId`), never a bare integer in a signature.
- Secrets are `Secret<T>`: no `Display`, redacted `Debug`, explicit `expose()`.
- States are enums carrying data (`Remote<T>`, `OrderState`), never `bool` flags plus related `Option` fields.
- Permissions are capability types (`Authenticated`); data-dependent permissions (ownership, funds) are witnesses bound to the state by a lifetime (`Owns<'s>`). Events are created from proofs, not from raw IDs.
- Mutating commands carry an `IdempotencyKey`; a retry (same requester, same key, same request) is accepted and does nothing, the same key with a different request is refused (`KeyReused`). A key belongs to its requester: it is recorded with who used it and for what, so another user's key never turns my request into a "retry" or a refusal (nor tells me that they used it).
- Lists that must not be empty are `NonEmpty<T>`; quantities carry their unit (`Cents`, `Duration`).
- `match` is exhaustive without `_` on enums. Errors are enums. Foreign and missing resources are indistinguishable (`NotFound`), in every observable way: the same error, the same events, the same everything a later request returns.
- **What one user is told never depends on another user's data** (noninterference, `N…` properties, pattern 22). Every flow that remains is a named declassification (`D…`) in `spec.rs`, in plain words, approved by the user; the `N…` checks allow exactly those.
- Arithmetic uses `checked_*`/`saturating_*`; conversions use `From`/`TryFrom`.
- `BTreeMap`/`BTreeSet` in state (determinism, `Ord` for the model checker).

**Never**
- `unsafe`, `unwrap`, `expect`, `panic!`, `[]` indexing or `as` casts in production code (the lints enforce this).
- `#[allow(..)]`. Exceptions only as `#[expect(lint, reason = "…")]`, narrow, with a real reason.
- Relaxing lints, weakening `verify.sh`, deleting or commenting out tests, harnesses or teeth checks to get green.
- Changing or removing anything the user approved in `spec.rs` without their approval, or entering a draft to avoid asking.
- Working around a compiler error by making a field `pub`, a constructor public, or cloning to escape a witness borrow. Such an error usually means the code attempts what the design forbids. Re-examine the design.
- Business rules in a shell. If Kotlin or TypeScript needs to know whether something is valid, the core says so in the `Screen`.
- A handler that reads state, storage or the event log itself (`SELECT … WHERE owner = $1` in a handler, filtering events in the shell) instead of asking the core. A `WHERE` clause is a load hint, never the permission check.
- Deciding on one snapshot and committing on another: locking to decide, unlocking, and locking again to write; handing `decide` a `&mut`; applying events outside the core's commit; loading stored events into a state except through `Ledger::restore`.

## The specification

`spec.rs` (one per core crate) is the only file the user must read. Each property is a `#[must_use] pub fn … -> Verdict` with a one-sentence doc comment and an identifier. A `Verdict` (`domain::Verdict`) is `Holds`, `Violated` or `NotApplicable`: the premise is part of the property (`Verdict::when(premise, conclusion)`, `Verdict::every(cases)` for "every …", `Verdict::of(conclusion)` for one without a premise), so the model checker knows when a property really spoke. The kinds:

- **I…** invariants – hold in every reachable state
- **P…** safety – nothing bad happens
- **F…** progress – the intended thing actually happens
- **U…** frame – nothing changes that the step does not name. The letter is for "unchanged", after TLA+'s `UNCHANGED` (the frame problem: Dafny's `modifies`, JML's `assignable`). Without it, a step that completes todo 1 and also renames todo 2 or bumps a counter satisfies every I/P/F property.
- **N…** noninterference – what one user is told never depends on what they may not see (Goguen and Meseguer). These judge **two runs at once** (a hyperproperty, Clarkson and Schneider), which is why they are not `P…`: a `P…` is a predicate over one run and cannot say "the same as in the other world". Without them, "a view contains only the reader's todos" holds while other people's data leaks indirectly: through an error that tells a foreign todo from a missing one, an ID that counts other users' actions, an idempotency key another user can use up.
- **D…** declassified – the flows to other users the spec allows, each one named in plain words ("D1 – a user who creates a todo learns how many todos were created before it, by anyone"). They are fields of `Released`; the `N…` checks allow exactly these and nothing else. A `D…` is a decision for the user, not an implementation detail: remove a flow by design when that is cheap, declare it otherwise, never hide it.
- **X…** excluded outcomes – the combinations of an input kind and an outcome kind that can never happen, each with why ("X3 – only a create takes an ID, so only a create is refused for want of one"). They live in one exhaustive `match`, `ruled_out(kind, outcome)`, without a catch-all.

Frames are declared, not written one by one: `footprint(before, input)` names, per command or event, the places of the state it may change (and, in an app core, the effects it may return), decided by the rules, not by what the implementation did; one generic check, `changes_only`, requires everything else to be equal. Its `match` is exhaustive, and a new state field stays unchanged until a place names it. Reads need no frame (guaranteed by types). Pattern 21 in `references/patterns.md`.

Noninterference is declared once, too: `seen_by(state, observer)` is everything an observer may know (anything else is private by default), and `told` is what their requests and queries tell them. **N1** compares two states that are the same for an observer, **N2** two runs in which others act in between; both allow exactly what the `D…` fields of `Released` release. A core with one user's data only (the template's app core) needs no `N…`; say so in its `spec.rs`. Pattern 22.

**The spec itself is checked** (pattern 23): green checks cannot show that the spec says what the user means. A property that never applied in the explored world fails as vacuous (`no_property_is_vacuous`; frame rules are listed in `FRAMES`); every input kind × outcome kind is reached or ruled out by an `X…` (`every_outcome_is_reached_or_ruled_out`; a combination the small world cannot reach gets another start, never an exemption); and the catalogue (`cargo test --release -p <core> catalogue -- --nocapture`) shows the shortest trace to every outcome and asks yes/no questions about behaviour the spec allows. `/zdack:spec` puts them to the user, and each answer goes into `spec.rs` (a property, a `D…`, or a note in `INTENDED`). Open questions are reported, never answered by the agent; they do not make `verify.sh` red.

The spec's checks take the implementation as a parameter (`check_step`, `check_commit`, `check_query`, `check_replay`, `log_replays`; `judge_*` return every verdict for the vacuity check), so the spec can judge deliberately broken implementations.

**Progress is mandatory.** A core that does nothing satisfies every safety property. So:
- every command or event has at least one P and one F property and its frame (U); every query a visibility P ("a view contains only what the reader may see") and an F ("the owner sees their own"), checked by `check_query`;
- `spec_has_teeth` in `model_check.rs` shows that broken implementations (no-op, permissive, forgets idempotency, a query that leaks foreign items, a query that returns nothing …) are caught;
- `frame_has_teeth` shows that implementations with one side change too many (another todo touched, another field of the same todo, a counter bumped, a key recorded for a refused request, an effect asked for twice) are caught by the frame property named for it;
- every property applies somewhere in the model check and every outcome is reached or ruled out, each with its teeth test (`vacuity_has_teeth`, `coverage_has_teeth`);
- the concurrency model shows that a non-atomic store (decide on a snapshot, commit later onto a changed state) is caught while the real ledger passes, and the restore model that a restore trusting the storage is caught;
- with per-user data, `noninterference_has_teeth` shows that implementations which pass every I/P/F/U property but leak are caught by N1 or N2 by name (a foreign todo refused unlike a missing one, a refusal that depends on another user's todo, an ID that counts more than `D…` releases, idempotency keys shared by everyone), and a test per `D…` shows it is a real flow (without it, the real implementation is caught).

## Workflow

New behaviour always goes **spec first**:

1. `/zdack:spec` – describe the feature, formulate I/P/F/U properties (and N/D with per-user data) and the outcome matrix (X), run the catalogue and put its questions to the user, get one approval for what needs one, add inputs as types with a no-op arm, extend the model-check world and the teeth test. Result: everything compiles, the new F properties are **red**.
2. `/zdack:feature` – implement until green: core logic, then shell, then bridge.
3. `/zdack:verify` – the Definition of Done; `--full` before merge, which includes mutation testing of the core crates.
4. `/zdack:gaps` – when `--full` reports a surviving mutant, or after a feature: a mutant that survives in a core crate is behaviour nothing pins down. It becomes a property the user approves (through `/zdack:spec`), or, only if no caller can observe it, a reviewed equivalence. Never a test that only kills the mutant.

5. `/zdack:promote` – only in a draft: the full checks, then one review page for the user, whose answers become the approved specification.

Other commands: `/zdack:new` (create a project), `/zdack:incident` (turn a production log line into a core test and a verdict), `/zdack:review` (assess an existing project and plan its migration), `/zdack:upgrade` (bring a project from its `[zdack] version` in `zdack.toml` up to the installed zdack, one migration note at a time, each change ending green).

The steps are the skills `spec`, `feature`, `promote`, `verify`, `gaps`, `incident`, `new`, `review` and `upgrade` that ship with zdack. How the user starts them depends on the agent: `/zdack:spec` and `/zdack:gaps` in Claude Code, Copilot CLI, Gemini CLI and Mistral Vibe, `/zdack-spec` and `/zdack-gaps` in OpenCode, the `spec` and `gaps` skills of the zdack plugin in Codex. When a step says "run `/zdack:verify`", use whatever starts that skill here, or follow its `SKILL.md` directly.

## The zdack hooks (when zdack is installed as a plugin or extension)

- **Session start:** injects the compact rules, plus one line when the project's zdack version differs from the installed one (older: suggest `/zdack:upgrade` to the user; newer: the user should update zdack).
- **The approved specification:** `.zdack/approved` holds each `spec.rs` as the user approved it. Only zdack writes there. Every edit of a `spec.rs` is compared with it, item by item:
  - *No question:* a new property (a new function) with its entry in the `judge_*` list under a new label. Give it everything it needs by full path, or import it inside its body: a new import at the top of the file counts as a change, because a trait it brings in could take over a method call in an approved property. Once the stop gate is green the property joins the approved copy (`UNREVIEWED.md` names it); weakening it then asks.
  - *A question:* an approved item changed or removed, and everything else that is new: a wider `footprint`, a `D…`, an `X…`, an `INTENDED` note, a new kind of input, a new `spec.rs`.
  - The shell never writes a `spec.rs`, `zdack.toml` or `.zdack`: use the edit tool.
- **Contracts at functions** (`kani::requires`, `kani::ensures`, `kani::modifies`; pattern 24) are part of the approved specification too, in any `.rs` file: adding, changing or removing one is a question; the code beside it is not. In a draft a new one is free.
- **Asking about the spec:** the edit is refused, and zdack remembers exactly the items it would change. Try every such edit once first, then ask the user **once** about all of them: for each a concrete situation, what happens today, what would happen, the shortest trace, your suggestion. Never a diff of `spec.rs`. They reply `zdack approve`; then apply exactly these items (any other version asks again).
- **Draft mode:** only the user switches it, with a message that is exactly `zdack draft` or `zdack promote`; never enter it, or suggest it, to avoid a question. In a draft new spec content needs no approval, also new kinds of input: add enum variants, match arms and `ALL`/`FRAMES` entries *after* the approved ones, naming them by path (`Command::Archive`). Record every assumption in `assumptions.md`: the situation, what you chose, its identifier. What was approved before stays protected, and so do all rule files. Left out until `--full`: noninterference, Kani, mutation testing. Every report starts with **UNREVIEWED SPECIFICATION**. `verify.sh --full` and CI fail in a draft.
- **Protected files:** an edit to one of these needs the user's approval: `spec.rs` (as above); everything in `.zdack` (never yours to edit); `scripts/verify.sh`; the lint and profile sections of a `Cargo.toml` (a new crate that only inherits the workspace lints is free); every file in a `teeth/` or `.cargo/` directory (`.cargo/config.toml`, `.cargo/mutants.toml`; cargo's configuration above the project and in CARGO_HOME too); in any directory (and in the directories that hold the project), `zdack.toml`, `clippy.toml`, `.clippy.toml`, `deny.toml`, `.deny.toml`, `rustfmt.toml`, `.rustfmt.toml`, `rust-toolchain`, `rust-toolchain.toml`, the dev shell's `flake.nix`, `flake.lock`, `shell.nix`, `devbox.json`, `devbox.lock`, `mise.toml`, `.mise.toml` and `.tool-versions`; a web shell's configs in any directory, `tsconfig*.json`, `eslint.config.*`, `vite.config.*` (its Content Security Policy), `vitest.config.*` and `playwright.config.*`; and the web shell's `apps/web/pnpm-workspace.yaml`, `apps/web/package.json` and `apps/web/scripts/bridge.sh`. The hook also catches shell commands and patches that write them, package-manager commands that rewrite a package.json, and a shell that runs the hook engine itself.
- **Approval of rule files:** Claude Code asks the user directly. In Codex, Copilot CLI, Gemini CLI, OpenCode and Mistral Vibe the edit is refused with an explanation: describe the change in plain words, ask the user to reply `zdack approve`, end the turn, and apply exactly that change once they have. The approval lasts until the end of that turn.
- **Quick check:** after every Rust edit, clippy runs on the touched crate; errors come back immediately.
- **Dev shell:** with `dev-shell = [...]` in the `[zdack]` table (e.g. `["nix", "develop", "-c"]`), the quick check and the stop gate run through that command prefix. A hook that reports `cargo` or another tool as missing although the project has a dev shell means the setting is absent: tell the user and propose it (zdack.toml is theirs), never work around it.
- **Stop gate:** finishing is refused while `scripts/verify.sh --quick` is red (at most 3 times, then the user is warned).
- **The `zdack` command:** every hook runs `zdack hook`, which the user installs (`zdack doctor` reports the project's version, dev shell and tools). A hook that says zdack is not installed, or names two different versions, means nothing is checked: tell the user (install `zdack`, or update it or the plugin so both have the same version; the zdack README, "Install"), and do not try to install it or work around the hook yourself.

A hook asking for approval is not an obstacle to route around. If a hook blocks, fix the cause or ask the user.

## Running in production

Read `references/operations.md` before writing a shell that talks to a database, writes logs, or calls an external service: the request log and its replay, the journal and restore, transactions, external systems, and what a user observes outside the core. Three rules a shell must never break:

- The core never logs and never reads a clock or randomness. Time and outside values enter through the `Envelope`; logs are the events, errors and effects the core returns.
- Nothing counts before it is recorded: decide → record (journal entry, then log line) → apply → answer. A failed record changes nothing and is answered 503; a read is answered only once its log line is written.
- Reads go through the core too: with a database the core says what to load (`needs`) and checks every returned row (`answer`).

## Honesty about limits

Use these terms exactly, in every final report:
- **guaranteed by types** – the compiler rejects the opposite, backed by a trybuild case
- **exhaustively checked (bounded)** – the model checker visited every state of the small world
- **symbolically proven** – a Kani harness ran successfully (say so only if it ran)
- **tested** – property or unit tests

Always unproven: shells (including the one function where a credential becomes an `Actor`, what a shell adds to what a user observes: timing, response sizes, headers, log lines, the queries a database shell runs for `needs`, the journal and request-log formats, the journal's durability, that every request's log line was written, and the database's isolation of a transaction), the authenticity of what the journal claims, HTTP/DB/UI libraries, the bridge's FFI layer, the compiler, the OS, and anything in a skipped verify step (e.g. "Kani not installed").

Checking the spec itself has limits too. Vacuity and outcome coverage are as bounded as the model check: a property that applies in the small world may still be vacuous in a larger one, and an `X…` is confirmed for the explored world only (**exhaustively checked (bounded)**). The catalogue's questions are a systematic aid, not a completeness claim: each lens finds only the kind of surprise it looks for, on shortest traces. A question the user has not answered is reported as open, never as decided.
