---
name: spec
description: Use first for any new feature or behaviour change in a zdack project. Turns a feature description into approved I/P/F/U/N properties, failing (red) checks and a teeth test, before any logic is written.
argument-hint: "[feature description]"
---

# zdack: specification first

Feature: $ARGUMENTS
(If the line above still shows a placeholder, use what the user asked for in their message.)

Goal of this step: the feature exists as **approved, executable properties** and as **types**, every check compiles, the new progress properties are **red**, and the spec provably rejects broken implementations. No business logic is written here.

Read the `zdack` skill first if it is not loaded, and `references/patterns.md` for the patterns.

## 1. Understand

- Read every `spec.rs` in the affected core crates (`server-core`, `app-core`, …) and their `model_check.rs`.
- Decide which cores the feature touches: server (authority, persistence), app (screens, flows), or both. Shared rules go into `domain`.
- If the description leaves a decision open that changes the properties (who may do it, what happens on retry, what the user sees on failure), ask the user now – one short round of questions.

## 2. Formulate the properties

Write them in plain sentences first, grouped and numbered, continuing the existing numbering:

- **I…** invariants that must hold in every state
- **P…** safety: who may do what, what must never happen, retries, foreign data
- **F…** progress: what must actually happen when the rules allow it
- **U…** frame: what the step may change; everything else stays exactly as it was
- **N…** noninterference: what one user is told never depends on another user's data (two runs compared)
- **D…** declassified: each flow to other users that remains allowed, named in plain words

Checklist for every new command/event:
- at least one P and one F property
- its frame (U), by default, in plain words for the user: "Complete changes only the status of this todo (and records the request's key)", "Typing changes only the draft". Name the places at the granularity the user thinks in (this todo's status, not "the todo"; the counter; the idempotency record), and, in an app core, the effects the event may ask for, each at most once. A refused request and a retry change nothing.
- who may trigger it (capability) and what a guest/foreigner gets (`NotFound`, no effect)
- what a retry with the same idempotency key does
- what a rejected request changes (nothing)
- for the app: what the `Screen` shows before, during and after, and on failure

Checklist for every new query (reads go through the core too):
- a visibility P property: "a view contains only what the reader may see, exactly as stored"
- an F property: "the owner (or whoever may see it) sees it"
- what a guest gets (nothing: a `QueryEnvelope` needs `Authenticated`) and what a foreign or missing resource gets (the same `NotFound`)
- that the answer has the shape of the question (a list for a list, one item or `NotFound` for one)

Checklist when the feature has per-user data (or touches data of more than one user, tenant or role):
- what each observer may know of it: their own items (which fields), their own keys; everything else is private by default. This becomes `seen_by` in `spec.rs`
- every way another user's data could reach them: refusals and error variants (foreign must look exactly like missing), IDs and counters (do they count other users' actions?), shared keys, limits or queues, ordering, list lengths
- for each such flow: remove it by design when that is cheap (per-user keys, the same refusal), otherwise declare it as a `D…` in plain words ("D2 – a member learns how many seats the team has left") and ask the user to decide. Never leave a flow unnamed
- that N1 and N2 cover the new requests and queries (they do once the inputs are in the model-check world and in the probes)

**Show the sentences to the user verbatim and wait for approval.** If the user is not reachable, continue but label them "UNREVIEWED SPECIFICATION" in the final report.

## 3. Types first

- New domain values → newtypes in `domain` with `FromUntrusted` parsers (+ property tests in `props.rs`).
- New commands/events → enum variants (`UserCmd`, `EventKind`). Events stay sealed by the `Event` struct's private field, so a new `EventKind` variant needs no attribute; shells must not construct events. New queries → `Query` variants and `#[non_exhaustive]` view types built from a witness. New capabilities/witnesses where permissions depend on data.
- Make as many properties as possible **true by type**, and add a `tests/ui/*.rs` trybuild case for each (`TRYBUILD=overwrite cargo test -p <crate> --test compile_fail`, review the `.stderr`).

## 4. Encode the properties

- Add each property to `spec.rs` as `#[must_use] pub fn … -> bool` with its identifier and sentence as doc comment, and add it to the list in `check_step` (writes) or `check_query` (reads). (The zdack hook asks the user to approve this edit – expected.)
- Frame properties are arms of `footprint` (its `match` is exhaustive, so the new variant does not compile without one): the rule's identifier and name, and its `Place`s (and effects). Its sentence goes into the list on `changes_only`. A new kind of place (a new state field some step may change) is a new `Place` variant with its line in `changes_only`'s `outside`. Never widen a footprint to make a check green without the user's approval: a wider frame is a weaker spec.
- In `decide`/`update`, give every new variant the **no-op arm** (`Ok(vec![])` / `(m, vec![])`). Never `todo!()` – it is forbidden and would panic.
- `model_check.rs`: add the new inputs to `all_requests()`/`all_queries()`/`all_events()`; keep the world small (it must finish in seconds).
- Extend `frame_has_teeth` with at least one implementation that does what the new command asks plus one side change the frame forbids (another item touched, another field of the same item, a counter bumped, a key recorded on a refusal, an extra effect), asserted with `assert_caught_by(name, "U…", …)`. Write side changes into `apply` or a store (via `check_commit`) as well as into `decide`: state changes happen there.
- Extend `spec_has_teeth` when a new kind of mistake becomes possible (e.g. a broken implementation that skips the new permission check). Every new query gets at least a broken implementation that leaks foreign items (caught by the visibility P) and one that returns nothing (caught by the F).
- Noninterference: a new kind of per-user data is a new field of `Seen` (and its line in `seen_by`); a declared flow is a new field of `Released` with its `D…` sentence. Add the new requests and queries to the N1 world (`ni_envelopes`, `probes_of`) and the N2 turns. Extend `noninterference_has_teeth` with an implementation that passes every I/P/F/U property (assert it with `assert_holds(check_with(…))`) and leaks through the new feature (a refusal that tells foreign from missing, an ID or count that reveals another user's action), asserted with `assert_caught_by(name, "N1", …)`; and for each new `D…`, a test that the real implementation is caught without it.
- Boundary tests for values the small world cannot reach; a Kani harness in `proofs.rs` for properties over whole value ranges.

## 5. Confirm red

Run `cargo test --release -p <core-crate>`:
- `every_reachable_state_satisfies_the_spec` **fails**, naming a new F property – this is the expected red state.
- `spec_has_teeth`, trybuild and all other tests **pass**.

If the main model check is already green, the new F properties do not demand anything: strengthen them. If the teeth test fails, the spec is too weak: strengthen it.

## 6. Report

- the approved properties (identifier + sentence, frames and declassifications included) and which are guaranteed by types
- what is red and why (the expected failing property)
- next step: `/zdack:feature`
