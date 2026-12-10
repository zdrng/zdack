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
  bindings/              UniFFI bridge: app-core → Kotlin/Swift. No decisions.
  bindgen/               build-time tool that generates the Kotlin/Swift code
  testkit/               model checker (dev-dependency only)
apps/android/            Kotlin/Compose shell: renders the Screen, runs effects
scripts/verify.sh        Definition of Done
```

- **The core is always Rust.** Core crates are `#![cfg_attr(not(test), no_std)]`, have no runtime dependencies except other core crates, and contain all business logic.
- **Shells are free to choose** (axum, Compose, React, Leptos …) and stay dumb: parse input, call the core, render output, execute effects.
- **Server core:** `decide(&State, &Envelope) -> Result<Vec<Event>, Error>` (read-only) and `apply(State, &Event) -> State` (by value) for writes, `query(&State, &QueryEnvelope) -> Result<View, QueryError>` for reads. All three are crate-private: shells hold a core-owned `Ledger` and write through `ledger.transact(|tx| { let d = tx.decide(&env); tx.commit(d, persist) })`, read through `ledger.query`, and start with `Ledger::restore(journal)`.
- **App core (Elm-style):** `update(Model, &Event) -> (Model, Vec<Effect>)` and `view(&Model) -> ViewModel`. Effects (HTTP calls) are **data**; the shell executes them and sends the result back as an event.
- **The bridge** exposes exactly three things to a UI: events in, a plain `Screen` record out, effects to execute. Rules are never duplicated in Kotlin or TypeScript: the shell asks the core.

The reference implementation is the template that ships with zdack: `template/` in the zdack installation, i.e. `../../template` relative to this skill's folder. When unsure how something is meant, read it there.

## References (read when needed)

- `references/patterns.md` – every pattern with code that compiles under the zdack lints. **Read before writing the first domain type.**
- `references/bridge.md` – the core ↔ shell protocol and how to add an event, an effect or a screen field.
- `references/shell-kotlin.md` – rules for the Kotlin/Compose shell.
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
- Mutating commands carry an `IdempotencyKey`; a retry is a no-op.
- Lists that must not be empty are `NonEmpty<T>`; quantities carry their unit (`Cents`, `Duration`).
- `match` is exhaustive without `_` on enums. Errors are enums. Foreign and missing resources are indistinguishable (`NotFound`).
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

`spec.rs` (one per core crate) is the only file the user must read. Each property is a `#[must_use] pub fn … -> bool` with a one-sentence doc comment and an identifier:

- **I…** invariants – hold in every reachable state
- **P…** safety – nothing bad happens
- **F…** progress – the intended thing actually happens
- **U…** frame – nothing changes that the step does not name. The letter is for "unchanged", after TLA+'s `UNCHANGED` (the frame problem: Dafny's `modifies`, JML's `assignable`). Without it, a step that completes todo 1 and also renames todo 2 or bumps a counter satisfies every I/P/F property.

Frame properties are declared, not written one by one: `footprint(before, input) -> Footprint` names, per command or event, the places of the state it may change (`Place::Done(id)`, `Place::Key(key)`, `Place::NextId`, …) and, in an app core, the effects it may return; one generic check, `changes_only`, blanks those places out in the state before and after and requires the rest to be equal. The `match` in `footprint` is exhaustive, so a new command does not compile until its frame is declared; a new state field is unchanged by every step until a place names it, so forgetting it makes the model check red instead of letting a side effect through. The footprint is decided by the rules, not by what the implementation returned: a request the rules refuse has an empty footprint even if an implementation accepts it. Reads need no frame property: `query(&State, …)` and `view(&Model)` cannot change anything (guaranteed by types). The journal's frame is F6: an extra entry does not restore.

`check_step(implementation, before, input) -> Result<(), &'static str>` judges one step and names the first violated property. `check_commit(before, input, outcome, after)` judges a commit against the state it lands on (atomicity), `check_query(implementation, state, query)` one read, `check_replay(restore, state, entry)` one restored journal entry. Because both take the implementation as a parameter, the spec can judge deliberately broken implementations.

**Progress is mandatory.** A core that does nothing satisfies every safety property. Every command or event gets at least one P and one F property and its frame (U), every query a visibility P ("a view contains only what the reader may see") and an F ("the owner sees their own"), checked by `check_query`; and `spec_has_teeth` in `model_check.rs` must show that broken implementations (no-op, permissive, forgets idempotency, a query that leaks foreign items, a query that returns nothing …) are caught, and `frame_has_teeth` that implementations with one side change too many (another todo touched, another field of the same todo, a counter bumped, a key recorded for a refused request, an effect asked for twice) are caught by the frame property named for it. The concurrency model must show that a non-atomic store (decide on a snapshot, commit later onto a changed state) is caught while the real ledger passes, and the restore model that a restore trusting the storage is caught.

## Workflow

New behaviour always goes **spec first**:

1. `/zdack:spec` – describe the feature, formulate I/P/F/U properties, get approval, add inputs as types with a no-op arm, extend the model-check world and the teeth test. Result: everything compiles, the new F properties are **red**.
2. `/zdack:feature` – implement until green: core logic, then shell, then bridge.
3. `/zdack:verify` – the Definition of Done; `--full` before merge.

Other commands: `/zdack:new` (create a project), `/zdack:review` (assess an existing project and plan its migration), `/zdack:upgrade` (bring a zdack project up to the installed zdack version: `[zdack] version` in `zdack.toml` names the version it is aligned with, and the migration notes of every newer version are applied one change at a time, each ending green).

The steps are the skills `spec`, `feature`, `verify`, `new`, `review` and `upgrade` that ship with zdack. How the user starts them depends on the agent: `/zdack:spec` in Claude Code, Copilot CLI, Gemini CLI and Mistral Vibe, `/zdack-spec` in OpenCode, the `spec` skill of the zdack plugin in Codex. When a step says "run `/zdack:verify`", use whatever starts that skill here, or follow its `SKILL.md` directly.

## The zdack hooks (when zdack is installed as a plugin or extension)

- **Session start:** injects the compact rules, plus one line when the project's zdack version differs from the installed one (older: suggest `/zdack:upgrade` to the user; newer: the user should update zdack).
- **Spec and rule protection:** edits to `spec.rs`, `zdack.toml`, `clippy.toml`, `deny.toml`, `.cargo/mutants.toml`, `scripts/verify.sh` or the lint/profile sections of a `Cargo.toml` require the user's approval. Claude Code asks the user directly. In Codex, Copilot CLI, Gemini CLI, OpenCode and Mistral Vibe the edit is refused with an explanation: describe the change in plain words, ask the user to reply `zdack approve`, end the turn, and apply exactly that change once they have. The approval lasts until the end of that turn.
- **Quick check:** after every Rust edit, clippy runs on the touched crate; errors come back immediately.
- **Stop gate:** finishing is refused while `scripts/verify.sh --quick` is red (at most 3 times, then the user is warned).

A hook asking for approval is not an obstacle to route around. If a hook blocks, fix the cause or ask the user.

## Running in production

Read `references/operations.md` before writing a shell that talks to a database, writes logs, or calls an external service.

- The core never logs and never reads a clock or randomness. Time and outside values enter through the `Envelope`. Logs are the events, errors and effects the core returns.
- The shell writes one structured line per request: `git_sha`, the parsed `Envelope`, the outcome. The sha is baked in at build time by CI (`option_env!("GIT_SHA")`).
- Events are the audit log. Store them append-only, in the same transaction as the projections.
- A production log is replayable. An incident becomes a core test: red means fix the code, green-but-wrong means a missing property for `/zdack:spec`.
- Events are persisted as journal entries (key, claimed request, events) before they are applied, and restored with `Ledger::restore`, which re-decides each entry. The journal is trusted for who asked; restore guarantees that what it rebuilds is a state the core can reach.
- With a database, `decide` takes a `Facts` slice, not the whole world. Each request is one transaction: load facts, decide, write, all through the same `Tx`. Isolation (`FOR UPDATE`, optimistic versions, `UNIQUE` on the idempotency key) is tested. Steps that must be atomic together are one command. External systems use a core state machine plus an outbox.
- Reads go through the core too. With a database the core says what to load (`needs(&Query) -> Load`), the shell runs it, and the core checks every returned row (`answer`). Over-fetching is caught; missing rows are not (tested).

## Honesty about limits

Use these terms exactly, in every final report:
- **guaranteed by types** – the compiler rejects the opposite, backed by a trybuild case
- **exhaustively checked (bounded)** – the model checker visited every state of the small world
- **symbolically proven** – a Kani harness ran successfully (say so only if it ran)
- **tested** – property or unit tests

Always unproven: shells (including the one function where a credential becomes an `Actor`, the queries a database shell runs for `needs`, the journal format and its durability, and the database's isolation of a transaction), the authenticity of what the journal claims, HTTP/DB/UI libraries, the bridge's FFI layer, the compiler, the OS, and anything in a skipped verify step (e.g. "Kani not installed").
