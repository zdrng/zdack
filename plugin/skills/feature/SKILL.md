---
name: feature
description: Use in a zdack project to implement a feature whose specification is already written and red. Turns red checks green in the core, then wires shell and bridge, without touching the spec.
argument-hint: "[feature]"
---

# zdack: from red to green

Feature: $ARGUMENTS
(If the line above still shows a placeholder, use what the user asked for in their message.)

Precondition: `/zdack:spec` has run – properties approved (in a draft: assumptions recorded), types in place, the model check red on a new F property. If not, run the spec step first.

## Rules for this step

- **`spec.rs` is read-only.** If the implementation seems to need a spec change, stop and ask the user, explaining which property and why.
- Never weaken lints, tests, the teeth test or `verify.sh`. A failing check means the code is wrong until proven otherwise.
- No business rule outside the core crates.

## 1. Core

- Implement the new arms in `decide`/`apply` or `query` (server) or `update`/`view` (app). Pure, total, panic-free; `checked_*` arithmetic; exhaustive `match`.
- Use the existing patterns: witnesses for data-dependent permissions, `Untrusted` → parse, idempotency for mutations.
- A new public entry point (a function or method a shell calls, re-exported from the core's `lib.rs`) gets a call in `crates/core-probe`, with its inputs taken from the export's parameters: only code the probe reaches is in the WebAssembly module whose imports `verify.sh` checks.
- Loop: `cargo test --release -p <core>` until green. Read the counterexample: `testkit` prints the **shortest** input sequence and the violated property.
- A red `U…` (frame) property means the step changes something its footprint does not name: a side effect. Remove it. If the change is intended, the frame is too narrow, which is a spec change: stop and ask the user, naming the place and the command.
- A red `N…` (noninterference) property means another user's data reaches the observer: the counterexample shows two states that are the same for them, both traces, and what each told them. Remove the flow (the same refusal for foreign and missing, per-user keys, nothing computed from others' data). If the flow is intended, it is a declassification, which is a spec change: stop and ask the user, with a `D…` sentence in plain words. Never widen `Seen` or `Released` to get green.

## 2. Shell

- **Server:** add the route/handler in `server-shell`: wrap input in `Untrusted`, parse, get the actor from the shell's single authentication function, build the `Envelope` (idempotency key from the header), and run it through the shell's one commit point: `ledger.transact(|tx| { let d = tx.decide(&envelope); tx.commit(d, record) })` under the store's lock (`record` writes the journal entry and the log line; the commit applies and answers only after it succeeded) (with a database: load the facts through the same transaction). Map errors to status codes. Reads build a `QueryEnvelope` and call `ledger.query(&q, record)` (with a database: run what `needs` asks for, pass the rows to `answer`); a handler never reads state or storage itself. No `if` about business rules.
- **Journal:** a new event or command variant needs its stored form in the shell's journal format, both directions (the exhaustive matches show where). Never apply events or build state in the shell; restore goes through `Ledger::restore`.
- **Bridge:** mirror new events/effects/screen fields in `bindings` (the exhaustive matches show where), then regenerate Kotlin and, for the web shell, `pnpm bridge` in `apps/web` (see `references/bridge.md`).
- **Kotlin:** handle new sealed-class cases in `when` without `else`; render new `Screen` fields; execute new effects in `EffectRunner`. See `references/shell-kotlin.md`.
- **TypeScript:** the type check names every `switch` that misses the new variant: handle it there, without `default`; render new `Screen` fields in `App.tsx`; execute new effects in `effects.ts`; cover a new user-visible flow in `e2e/`. See `references/shell-web.md`.

## 3. Prove more, where it pays

- Kani harness for properties over large ranges (counters, amounts, IDs), as value-level lemmas over small pure functions (see "Kani in practice" in `references/tooling.md`).
- Mutation testing of the changed code: `git diff <base> > target/changes.diff && scripts/verify.sh --mutants --in-diff target/changes.diff`. A surviving mutant is behaviour the new spec does not pin down: run `/zdack:gaps` and propose the property that kills it (spec change → approval), never a test that only kills the mutant.

## 4. Ask what the new code allows

Once the core is green, run the catalogue of every core you changed: `cargo test --release -p <core> catalogue -- --nocapture`. An open question that was not there before the feature (and is not in `spec::INTENDED`) is behaviour the new code allows that nobody decided: show it to the user, yes/no, with its trace. Their answer is a spec change (a property, a `D…`, or an `INTENDED` note) and needs approval; do not change behaviour on your own. In a draft, record it in `assumptions.md` with the answer you suggest instead of asking.

## 5. Done

Run `/zdack:verify` (or `scripts/verify.sh`). Finish only when green.

Final report:
- what was implemented, by crate
- for each new property: **guaranteed by types / exhaustively checked (bounded) / symbolically proven / tested**
- the questions the catalogue raised and what the user answered (or that they are open)
- what is unproven (shell code, Kotlin not compiled here, Kani not installed, …)
