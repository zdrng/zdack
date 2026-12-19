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
- **The core can do no I/O, checked twice.** At the source: `no_std`, no dependencies outside `allowed-deps`, `unsafe` forbidden (`verify.sh`, "Core purity"). In the binary: `crates/core-probe` links every core crate into one WebAssembly module for `wasm32v1-none`, a target without `std`, and the module must have **zero imports** (`verify.sh`, "Core imports nothing"). In WebAssembly every way out (clock, randomness, files, network, environment, a logger) is an import, so a module without imports can only compute and hand its results back. That covers the core's whole dependency closure as compiled, including any crate added to `allowed-deps`. It covers only the code the probe's exports reach: **a new public entry point of a core crate gets a call in `core-probe`**, and a new core crate a dependency and an export named after it (`verify.sh` checks both against `zdack.toml`). It says nothing about the native build, about shells, or about what the core computes.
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
- Changing `spec.rs` without the user's explicit approval. The zdack hook will ask; state in plain words what changes and why.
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

Frame properties are declared, not written one by one: `footprint(before, input) -> Footprint` names, per command or event, the places of the state it may change (`Place::Done(id)`, `Place::Key(key)`, `Place::NextId`, …) and, in an app core, the effects it may return; one generic check, `changes_only`, blanks those places out in the state before and after and requires the rest to be equal. The `match` in `footprint` is exhaustive, so a new command does not compile until its frame is declared; a new state field is unchanged by every step until a place names it, so forgetting it makes the model check red instead of letting a side effect through. The footprint is decided by the rules, not by what the implementation returned: a request the rules refuse has an empty footprint even if an implementation accepts it. Reads need no frame property: `query(&State, …)` and `view(&Model)` cannot change anything (guaranteed by types). The journal's frame is F6: an extra entry does not restore.

Noninterference is declared once, too: `seen_by(state, observer) -> Seen` is everything an observer may know (their own items, their own keys, and what `D…` releases); two states with the same `Seen` are the same for them. `told(implementation, state, acts)` is what the observer's requests and queries tell them (the core's outcome or answer, everything a shell can show them). **N1** pairs every two reachable states that are the same for an observer and requires the same `told` for every probe (every request and query, and short sequences of them); **N2** runs two worlds side by side, the observer acting in both and everyone else in both, one or the other, and requires the same `told` at every observer step while what `D…` released agrees. The generic two-run check is `testkit::noninterference`; `check_noninterference` and `check_interleaving` judge one pair. A new kind of per-user data is a new field of `Seen` (default: private); a new flow is a new field of `Released` with its `D…` sentence. What a shell adds (timing, response size, log lines) is outside the model and stays unproven. A core with one user's data only (the template's app core: one device, one user) needs no `N…`; say so in its `spec.rs`.

**The spec itself is checked** (pattern 23 in `references/patterns.md`). Verification shows that the code meets the spec; it cannot show that the spec says what the user means. Three machine aids, from model-checking practice, close part of that gap:
- **Vacuity.** A property whose premise never held in the explored world is true and was never checked ("after a delete, a complete is refused" in a world that never deletes). The model checker records every property's verdict on every step (`testkit::survey`, `testkit::judged`) and fails, naming each one, if a property never applied (`no_property_is_vacuous`). Frame rules are listed in `FRAMES`, so an arm of `footprint` that is never reached is reported too. `vacuity_has_teeth` shrinks the world on purpose (no deletes, no ticks) and requires the check to report the properties about the missing input.
- **Outcome coverage.** For every input kind × outcome kind (each command, query or event variant × each success shape and each refusal), the survey records the shortest trace that reaches it. A combination must be reached or ruled out by an `X…`, which the checker confirms by never seeing it (`every_outcome_is_reached_or_ruled_out`). A combination the small world cannot reach gets another start (the template's server explores again from a state with one ID left), never an exemption. The kind enums have `ALL` lists and exhaustive `of` and `ruled_out` matches: a new variant does not compile until it has a kind and every combination is decided. `coverage_has_teeth` shows a missing start and a contradicted `X…` being reported.
- **The catalogue.** `cargo test --release -p <core> catalogue -- --nocapture` prints a short list for a human: per input kind, the shortest trace to every outcome; the confirmed `X…`; and behaviour the spec allows that may not be intended, as yes/no questions, found by lenses over the whole world, not by hand (server: a request about a deleted item accepted, a key reused for a different request, an accepted request with nothing to do, a part of the state that never goes back, two users' requests whose order matters; app: an offered action that does nothing, two answers in flight whose order changes the screen). `/zdack:spec` puts the questions to the user. Each answer goes into `spec.rs`: a new property, a `D…`, or a note in `INTENDED` (the catalogue lists it as answered, and fails once the note is stale). Open questions do not make `verify.sh` red; they are reported.

`check_step(implementation, before, input) -> Result<(), &'static str>` judges one step and names the first violated property; `judge_commit`/`judge_step`/`judge_query` return every property's verdict, for the vacuity check. `check_commit(before, input, outcome, after)` judges a commit against the state it lands on (atomicity), `check_query(implementation, state, query)` one read, `check_replay(restore, state, entry)` one restored journal entry, `log_replays(rerun, log, state)` a request log (F7). Because both take the implementation as a parameter, the spec can judge deliberately broken implementations.

**Progress is mandatory.** A core that does nothing satisfies every safety property. Every command or event gets at least one P and one F property and its frame (U), every query a visibility P ("a view contains only what the reader may see") and an F ("the owner sees their own"), checked by `check_query`; and `spec_has_teeth` in `model_check.rs` must show that broken implementations (no-op, permissive, forgets idempotency, a query that leaks foreign items, a query that returns nothing …) are caught, and `frame_has_teeth` that implementations with one side change too many (another todo touched, another field of the same todo, a counter bumped, a key recorded for a refused request, an effect asked for twice) are caught by the frame property named for it. Every property must apply somewhere in the model check (`no_property_is_vacuous`) and every outcome be reached or ruled out (`every_outcome_is_reached_or_ruled_out`), each with its teeth test. The concurrency model must show that a non-atomic store (decide on a snapshot, commit later onto a changed state) is caught while the real ledger passes, and the restore model that a restore trusting the storage is caught. With per-user data, `noninterference_has_teeth` must show that implementations which pass every I/P/F/U property but leak are caught by N1 or N2 by name (a foreign todo refused unlike a missing one, a refusal that depends on another user's todo, an ID that counts more than `D…` releases, idempotency keys shared by everyone), and a test must show that each `D…` is a real flow (without it, the real implementation is caught).

## Workflow

New behaviour always goes **spec first**:

1. `/zdack:spec` – describe the feature, formulate I/P/F/U properties (and N/D with per-user data) and the outcome matrix (X), run the catalogue and put its questions to the user, get approval, add inputs as types with a no-op arm, extend the model-check world and the teeth test. Result: everything compiles, the new F properties are **red**.
2. `/zdack:feature` – implement until green: core logic, then shell, then bridge.
3. `/zdack:verify` – the Definition of Done; `--full` before merge, which includes mutation testing of the core crates.
4. `/zdack:gaps` – when `--full` reports a surviving mutant, or after a feature: every mutant that survives in a core crate is behaviour nothing pins down. For each one, it says in plain words what is not pinned down and proposes the property (I/P/F/U/N, a frame or a coverage statement) that kills it, through the `/zdack:spec` flow; only a mutant that cannot change anything a caller observes becomes a reviewed equivalence in `.cargo/mutants.toml`. Never a test that only kills the mutant.

Other commands: `/zdack:new` (create a project), `/zdack:review` (assess an existing project and plan its migration), `/zdack:upgrade` (bring a zdack project up to the installed zdack version: `[zdack] version` in `zdack.toml` names the version it is aligned with, and the migration notes of every newer version are applied one change at a time, each ending green).

The steps are the skills `spec`, `feature`, `verify`, `gaps`, `new`, `review` and `upgrade` that ship with zdack. How the user starts them depends on the agent: `/zdack:spec` and `/zdack:gaps` in Claude Code, Copilot CLI, Gemini CLI and Mistral Vibe, `/zdack-spec` and `/zdack-gaps` in OpenCode, the `spec` and `gaps` skills of the zdack plugin in Codex. When a step says "run `/zdack:verify`", use whatever starts that skill here, or follow its `SKILL.md` directly.

## The zdack hooks (when zdack is installed as a plugin or extension)

- **Session start:** injects the compact rules, plus one line when the project's zdack version differs from the installed one (older: suggest `/zdack:upgrade` to the user; newer: the user should update zdack).
- **Spec and rule protection:** edits to `spec.rs`, `zdack.toml`, `clippy.toml`, `deny.toml`, `.cargo/mutants.toml`, `scripts/verify.sh`, the lint/profile sections of a `Cargo.toml`, and a web shell's `tsconfig.json`, `eslint.config.js`, `vite.config.ts`, `playwright.config.ts`, `pnpm-workspace.yaml` and `teeth/` require the user's approval. Claude Code asks the user directly. In Codex, Copilot CLI, Gemini CLI, OpenCode and Mistral Vibe the edit is refused with an explanation: describe the change in plain words, ask the user to reply `zdack approve`, end the turn, and apply exactly that change once they have. The approval lasts until the end of that turn.
- **Quick check:** after every Rust edit, clippy runs on the touched crate; errors come back immediately.
- **Dev shell:** with `dev-shell = [...]` in the `[zdack]` table (e.g. `["nix", "develop", "-c"]`), the quick check and the stop gate run through that command prefix. A hook that reports `cargo` or another tool as missing although the project has a dev shell means the setting is absent: tell the user and propose it (zdack.toml is theirs), never work around it.
- **Stop gate:** finishing is refused while `scripts/verify.sh --quick` is red (at most 3 times, then the user is warned).
- **The `zdack` command:** every hook runs `zdack hook`, which the user installs. A hook that says zdack is not installed, or names two different versions, means nothing is checked: tell the user (install `zdack`, or update it or the plugin so both have the same version; the zdack README, "Install"), and do not try to install it or work around the hook yourself.

A hook asking for approval is not an obstacle to route around. If a hook blocks, fix the cause or ask the user.

## Running in production

Read `references/operations.md` before writing a shell that talks to a database, writes logs, or calls an external service.

- The core never logs and never reads a clock or randomness. Time and outside values enter through the `Envelope`. Logs are the events, errors and effects the core returns.
- The shell writes one JSON line per request: `git_sha`, the input as the core received it (a shell-side DTO of the parsed envelope: resolved actor, never a token; key; command or query) and the outcome as data (events or refusal; for a read, the IDs only). A request refused at the border gets its own line kind with the reason and nothing to replay. The line is written under the same lock as the commit, so the log order is the commit order (F7).
- Nothing counts before it is recorded: decide → record (journal entry, then log line) → apply → answer. `Tx::commit` applies and returns the outcome only after the shell's `record` succeeded; a failed record changes nothing and is answered 503, the client retries with the same key (P13, U7). A read is answered only once its line is written.
- A retry (same requester, key and request) gets the original outcome, whatever happened since (F9): the key's record holds what its request was told. The sha is baked in at build time by CI (`option_env!("GIT_SHA")`).
- Events are the audit log. Store them append-only, in the same transaction as the projections.
- A production log is replayable: `server-shell replay <log>` refuses lines of another build (`git checkout <sha>`), reads every input back through the border's own parsers, reruns it through `Ledger::rerun` (the same `transact`/`decide`/`commit`), and stops at the first line whose outcome differs. `--emit-test <line>` turns a line into a core test in `incident.rs`: red means fix the code, green-but-wrong means a missing property for `/zdack:spec`. `/zdack:incident` runs the whole path, from the build that wrote the line to the verdict.
- Events are persisted as journal entries (key, claimed request, events) before they are applied, as part of the request's record, and restored with `Ledger::restore`, which re-decides each entry. The journal is trusted for who asked; restore guarantees that what it rebuilds is a state the core can reach.
- With a database, `decide` takes a `Facts` slice, not the whole world. Each request is one transaction: load facts, decide, write, all through the same `Tx`. Isolation (`FOR UPDATE`, optimistic versions, `UNIQUE` on the requester and idempotency key) is tested. Steps that must be atomic together are one command. External systems use a core state machine plus an outbox.
- Reads go through the core too. With a database the core says what to load (`needs(&Query) -> Load`), the shell runs it, and the core checks every returned row (`answer`). Over-fetching is caught; missing rows are not (tested).
- Noninterference covers what the core tells a user. What the shell adds (timing, response size, headers, log lines, rate limits) is outside the model: render only what the core returned, give foreign and missing the same response, and keep logs away from users (`operations.md`, section 13). Unproven.

## Honesty about limits

Use these terms exactly, in every final report:
- **guaranteed by types** – the compiler rejects the opposite, backed by a trybuild case
- **exhaustively checked (bounded)** – the model checker visited every state of the small world
- **symbolically proven** – a Kani harness ran successfully (say so only if it ran)
- **tested** – property or unit tests

Always unproven: shells (including the one function where a credential becomes an `Actor`, what a shell adds to what a user observes: timing, response sizes, headers, log lines, the queries a database shell runs for `needs`, the journal and request-log formats, the journal's durability, that every request's log line was written, and the database's isolation of a transaction), the authenticity of what the journal claims, HTTP/DB/UI libraries, the bridge's FFI layer, the compiler, the OS, and anything in a skipped verify step (e.g. "Kani not installed").

Checking the spec itself has limits too. Vacuity and outcome coverage are as bounded as the model check: a property that applies in the small world may still be vacuous in a larger one, and an `X…` is confirmed for the explored world only (**exhaustively checked (bounded)**). The catalogue's questions are a systematic aid, not a completeness claim: each lens finds only the kind of surprise it looks for, on shortest traces. A question the user has not answered is reported as open, never as decided.
