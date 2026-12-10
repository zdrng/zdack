---
name: review
description: Assess an existing project against the zdack principles and write a phased migration plan in which every phase ends green.
disable-model-invocation: true
argument-hint: "[path or area to focus on]"
---

# zdack: review and migration plan

Focus: $ARGUMENTS
(If the line above still shows a placeholder, use what the user asked for in their message.)

Read-only until the user accepts the plan. Do not change code in this step.

If the project already has a `zdack.toml` whose `[zdack] version` is older than the installed zdack (or has none), say so and suggest `/zdack:upgrade` for the changes zdack made since; this review covers the rest.

## 1. Inventory

- Languages and layout. zdack requires a **Rust core**; for a non-Rust backend the plan starts by extracting one area into a new Rust core behind the existing API.
- Where business decisions live today (handlers, services, UI code, SQL), and where I/O is mixed into them.
- Existing tests: unit, property-based, integration; CI.

## 2. Measure (Rust projects)

Run clippy with the zdack lint set **without editing any file**, and count findings per lint:

```bash
cargo clippy --workspace --all-targets --message-format=short -- \
  -W clippy::unwrap_used -W clippy::expect_used -W clippy::panic -W clippy::indexing_slicing \
  -W clippy::arithmetic_side_effects -W clippy::as_conversions -W clippy::wildcard_enum_match_arm \
  -W clippy::allow_attributes -W clippy::iter_over_hash_type -W clippy::pedantic 2>&1 \
  | grep -oE 'clippy::[a-z_]+' | sort | uniq -c | sort -rn
```

Then look for, with file:line examples:
- primitive obsession: `String`/`u32`/`i64` for emails, money, IDs, titles in signatures
- `bool` flags and clusters of `Option` fields that encode a state
- authorization as `if user.is_admin` checks instead of capability values; ownership checks far from the action
- **Complete mediation:** every read and every write goes through the core. Look for handlers that query the database or read state, caches or the event log themselves (`SELECT … WHERE owner = $1` in a handler is a permission check in unproven code), state types with public fields or getters, events a shell can construct, and more than one place where a credential becomes a user. In a zdack project: `State` fields private, `Event` sealed by its type (`pub struct Event(EventKind)`; older projects: every variant `#[non_exhaustive]`, which nothing enforces for new variants), reads through `Ledger::query` (or `needs`/`answer` with a database), one authentication function in the shell.
- raw request data reaching business logic; secrets in `Debug`/logs
- money or quantities as floats; unchecked arithmetic
- missing idempotency on mutating endpoints
- hash-map iteration in state, hidden time/randomness/env reads in logic
- `unsafe`
- **Replayable logs:** one structured line per request with the git sha, the parsed input as data (a DTO, not a `Debug` string; the resolved actor, never a token) and the outcome as data; border refusals as their own line kind with the reason only; reads logged without their content. The line is written under the lock (or in the transaction) that commits, not after it. Reading a line back goes through the same parsers as the HTTP border, not a second one. A replay command checks the sha, reruns through the core's commit path and stops at the first difference. No logging inside the core.
- **Atomic requests:** loading facts, deciding and writing happen in one transaction, or with optimistic versioning. Idempotency keys are protected by a unique constraint. In a zdack project this is a type: `decide` gets `&State`/`&Facts`, never `&mut`; the shell holds a core-owned `Ledger` (or `Tx` over its database) and commits a `Decision<'tx>` only through the transaction that made it. Look for shells that own the state themselves (`Mutex<State>` plus an `execute` that calls `decide` and `apply`), that lock twice per request, or that apply events outside the core; for a model-checked interleaving of two requests with a non-atomic store in the teeth test; and for a concurrency test against the real store.
- **No unnamed side effects (frame):** for each command, can it change anything the spec does not mention (another record, another field of the same record, a counter, the idempotency table on a refused request, an extra call or message)? In a zdack project: `spec.rs` has a `footprint` with an exhaustive `match` over every command (and, in an app core, every event, with the effects it may return), checked by `changes_only` in `check_step`/`check_commit`, and `frame_has_teeth` catches a side change per frame property with `assert_caught_by`. Older projects without frames: list the commands whose side effects are unconstrained.
- **No unnamed flows between users (noninterference):** can one user learn anything about another's data from what the system tells them? Look for errors that tell "not yours" from "does not exist" (`403` vs `404`, different messages or timing), IDs or counters shared by all users (sequential IDs reveal how many others created), idempotency keys, rate limits or queues shared between users, list endpoints whose length or order depends on others' data. In a zdack project: `spec.rs` has `seen_by`, `told`, N1 and N2, every remaining flow is a named `D…` in `Released`, the model check runs `testkit::noninterference` for every observer, and `noninterference_has_teeth` catches leaking implementations by name. Older projects: list every flow found and whether to remove or declare it.
- **Audit trail:** events are stored append-only, in the same transaction as the state they change, and persisted before they are applied. Stored events come back only through a core restore that decides every entry again (`Ledger::restore`), never by building a state in the shell.

## 3. Score

Per principle, 0 (absent) to 3 (enforced by compiler or checker): pure core · parsed inputs · typed IDs/units · state as enums · capabilities/witnesses · complete mediation (reads and writes) · atomic commit · idempotency · noninterference · spec + model checking · lints/CI · supply chain.

## 4. Plan

Phases, ordered by risk reduction per effort. **Every phase ends with a green build and can be the last one.** For each phase: goal, concrete steps (with files), done-criterion, rough size (S/M/L).

Default skeleton, adapt to the findings:
0. **Safety net** – `zdack.toml` (with `[zdack] version` set to the installed zdack version, from the template's `zdack.toml`), `scripts/verify.sh`, `cargo-deny`, CI running it.
1. **Lints** – adopt the zdack lint set as warnings, fix by category (most dangerous first: panics, arithmetic, casts), then switch to deny. No mass `#[expect]`.
2. **Vocabulary** – a `domain` crate with `Untrusted`, `Secret`, typed IDs, units, the first newtypes; push parsing to the boundary.
3. **First core** – extract the riskiest business area (usually permissions or money) into a `-core` crate: state machine, `spec.rs` with I/P/F/U (and N/D when it holds data of several users), model check, teeth test.
4. **Thin the shell** – route that area's handlers through the core, reads included (`query`, or `needs`/`answer` over the database); delete the old logic and the direct queries.
5. **Next areas** – repeat 3–4 by risk.
6. **Proof depth** – Kani harnesses, and the mutation gate in CI (`verify.sh --full`: no surviving mutant in a core crate, every equivalence with a reviewed reason; survivors are spec gaps for `/zdack:gaps`); app core and bridge if there is a UI.

## 5. Deliver

Write the review to `ZDACK_REVIEW.md` in the project root (findings with file:line, scores, plan), then summarize the top three risks and phase 0–1 in the reply. Ask whether to start phase 0.
