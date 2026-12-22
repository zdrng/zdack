---
name: spec
description: Use first for any new feature or behaviour change in a zdack project. Turns a feature description into I/P/F/U/N properties (approved by the user, or recorded as assumptions in a draft), checked for vacuity and outcome coverage, with the questions about what the spec allows answered, then failing (red) checks and a teeth test, before any logic is written.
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
- **E…** assumed: what is taken for granted about a program outside, tested against one version of it, never proven (`references/outside.md`)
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

The general goals, for every app: what the screen shows is true; deleted means no longer in effect; nothing fails silently; nothing permanent without permission. Propose each as a situation in this app ("You delete a rule, but a copy under another name still allows the connection. Acceptable?") and turn the answers into properties.

Checklist when a program outside is involved (a daemon, another API, a device), all in `references/outside.md`:
- commands are `Requested<T>`, everything shown as fact is `Observed<T>`, and after a command the screen does not know until the program has reported
- the model check has a hostile program: it renames, drops, reorders and stays silent
- what no code can guarantee against it is an `E…` with its program, version and test. Find and maintain these yourself; ask the user only when one changes what they experience
- the attack on the real program (`testkit::attack`) judges by the general goals, and finds what is wrong with a naive client first

Every property has a premise ("if the owner completes their todo, …", "every deleted todo …") and the premise must be able to hold in the model-check world: a property whose premise never holds is vacuous, true without ever being checked. Write the premise into the sentence, so the user sees when the property speaks.

The outcome matrix, for every new kind of input: every outcome it can come to (accepted and what changes, nothing to do, a retry, each refusal; in an app: nothing, a change of the screen, each kind of call it asks for), and for each one it can never come to an **X…** statement in plain words saying why ("X3 – only a create takes an ID, so only a create is refused for want of one"). A new refusal (error variant) is a new column for every input kind.

## 3. Check what the spec allows, then ask

Green checks show that the code meets the spec; they cannot show that the spec says what the user means. Before asking for approval:

1. **Run the spec checks on the current code:** `cargo test --release -p <core> -- no_property_is_vacuous every_outcome every_reaction` (one run per core). They must be green before the feature starts: a vacuous property or an unreached outcome in the existing spec is a finding for the user (see `/zdack:verify`).
2. **Run the catalogue of every core the feature touches:** `cargo test --release -p <core> catalogue -- --nocapture`. It prints, per kind of input, the shortest trace to each outcome, the `X…` statements the checker confirmed, and the open questions: behaviour the spec allows that may not be intended, found by lenses over the whole world (server: a request about a deleted item accepted, a key reused for another request, an accepted request with nothing to do, a part of the state that never goes back, two users' requests whose order matters; app: an offered action that does nothing, two answers whose order changes the screen). Read the questions that touch the feature.
3. **Apply the same lenses to the new sentences**, by hand: what may happen after the new item ends (is deleted, closed, paid)? What does a retry with a key used for something else do? Can the new command be accepted with nothing to do? What can never be undone? Which pairs of requests (two users, or a request and its answer) give a different result in the other order?
4. **Show the user**, verbatim and together: the sentences, the outcome matrix with its `X…` statements, and every question as a yes/no question in plain words, with its shortest trace ("A complete of a deleted todo, sent with the key of an earlier complete, is accepted as a retry. Intended?"). Each answer goes into `spec.rs`: "not intended" becomes a new property (P/F/U/X); a flow to another user becomes a `D…`; "intended" becomes a note in `spec::INTENDED` (the question's key and the answer in the user's words), after which the catalogue lists it as answered. Never answer a question yourself, and never change behaviour in response to one without the user's answer.

**Ask once, about behaviour.** The user decides; they do not proofread. New properties that only demand more need no approval: list them. What needs a decision (a changed or removed property, a frame, a `D…`, an `X…`, an `INTENDED` note, the open questions) goes into one message, riskiest first, each as a situation with your suggested answer. Then wait for the answers.

**In a draft** (`zdack spec mode` says `draft`) do not wait. Choose the answer you would have suggested, write each one to `assumptions.md` as you go (the situation, what you chose, its identifier in the spec), and continue. Label the final report "UNREVIEWED SPECIFICATION". `/zdack:promote` puts the assumptions to the user later, all at once. If the user is not reachable outside a draft, stop at what needs a decision and do the rest.

## 4. Types first

- New domain values → newtypes in `domain` with `FromUntrusted` parsers (+ property tests in `props.rs`).
- New commands/events → enum variants (`UserCmd`, `EventKind`). Events stay sealed by the `Event` struct's private field, so a new `EventKind` variant needs no attribute; shells must not construct events. New queries → `Query` variants and `#[non_exhaustive]` view types built from a witness. New capabilities/witnesses where permissions depend on data.
- Make as many properties as possible **true by type**, and add a `tests/ui/*.rs` trybuild case for each (`TRYBUILD=overwrite cargo test -p <crate> --test compile_fail`, review the `.stderr`).

## 5. Encode the properties

- Add each property to `spec.rs` as `#[must_use] pub fn … -> Verdict` with its identifier and sentence as doc comment, and add it to the list in `judge_commit`/`judge_step` (writes) or `judge_query` (reads). (The zdack hook lets a new property and its entry through; it refuses what changes an approved item, and says how to ask.) The premise is explicit: `Verdict::when(premise, conclusion)`, `Verdict::every(cases)` for "every …" (not applicable without a case), `Verdict::NotApplicable` from an early return; `Verdict::of(conclusion)` only for a property without a premise. Never return `Holds` where the premise does not hold: that hides a vacuous property.
- New kinds of input or outcome: a variant of the kind enums (`Command`/`Came`, `Asked`/`Answered` in the server, `Input`/`Reaction` in the app), in its `ALL` list, and every new combination decided in the exhaustive `ruled_out` `match` (`None`: reachable; `Some(X…)`: ruled out, with its sentence). The `match` has no catch-all, so a new variant does not compile until every combination is decided.
- A new frame rule goes into `FRAMES` too, so an arm the world never reaches is reported as vacuous.
- Frame properties are arms of `footprint` (its `match` is exhaustive, so the new variant does not compile without one): the rule's identifier and name, and its `Place`s (and effects). Its sentence goes into the list on `changes_only`. A new kind of place (a new state field some step may change) is a new `Place` variant with its line in `changes_only`'s `outside`. Never widen a footprint to make a check green without the user's approval: a wider frame is a weaker spec.
- In `decide`/`update`, give every new variant the **no-op arm** (`Ok(vec![])` / `(m, vec![])`). Never `todo!()` – it is forbidden and would panic.
- `model_check.rs`: add the new inputs to `all_requests()`/`all_queries()`/`all_events()`; keep the world small (the template's server world takes under a minute per check in release mode), but big enough that every premise holds somewhere and every allowed outcome is reached. An outcome the small world cannot reach (a counter at its end) gets a second start in the survey, as `boundary_start()` (explored to `BOUNDARY_DEPTH`) in the template's server model check does, not an exemption.
- Extend `vacuity_has_teeth` when it helps: a world without the new input must report the new properties as vacuous (`assert_vacuous(name, "F…", …)`).
- Extend `frame_has_teeth` with at least one implementation that does what the new command asks plus one side change the frame forbids (another item touched, another field of the same item, a counter bumped, a key recorded on a refusal, an extra effect), asserted with `assert_caught_by(name, "U…", …)`. Write side changes into `apply` or a store (via `check_commit`) as well as into `decide`: state changes happen there.
- Extend `spec_has_teeth` when a new kind of mistake becomes possible (e.g. a broken implementation that skips the new permission check). Every new query gets at least a broken implementation that leaks foreign items (caught by the visibility P) and one that returns nothing (caught by the F).
- Noninterference: a new kind of per-user data is a new field of `Seen` (and its line in `seen_by`); a declared flow is a new field of `Released` with its `D…` sentence. Add the new requests and queries to the N1 world (`ni_envelopes`, `probes_of`) and the N2 turns. Extend `noninterference_has_teeth` with an implementation that passes every I/P/F/U property (assert it with `assert_holds(check_with(…))`) and leaks through the new feature (a refusal that tells foreign from missing, an ID or count that reveals another user's action), asserted with `assert_caught_by(name, "N1", …)`; and for each new `D…`, a test that the real implementation is caught without it.
- **The dumbest code.** For every property and every contract ask: *what is the dumbest code that satisfies this?* If that code is wrong, a condition is missing. Example: "after a create the counter is above every issued ID" is satisfied by `advance` returning `u32::MAX`, which uses up all IDs at the first create; F10 ("exactly one ID") rules it out. Write that dumbest code as a broken implementation into the teeth test.
- **Contracts at the function** (`#[cfg_attr(kani, kani::ensures(…))]`, pattern 24) for small pure functions whose result a contract can pin down completely, each with a `#[kani::proof_for_contract(f)]` harness in `proofs.rs`. A new or changed contract is a spec change: the hook asks.
- Boundary tests for values the small world cannot reach; a Kani harness in `proofs.rs` for properties over whole value ranges.

## 6. Confirm red

Run `cargo test --release -p <core-crate>`:
- `every_reachable_state_satisfies_the_spec` **fails**, naming a new F property – this is the expected red state. The checks that survey the real implementation (`no_property_is_vacuous`, `every_outcome_is_reached_or_ruled_out`/`every_reaction_…`, the catalogue) fail with the same violation: expected too.
- `spec_has_teeth`, `vacuity_has_teeth`, `coverage_has_teeth`, trybuild and all other tests **pass**.

If the main model check is already green, the new F properties do not demand anything: strengthen them. If the teeth test fails, the spec is too weak: strengthen it.

## 7. Report

- the approved properties (identifier + sentence, frames, `X…` statements and declassifications included) and which are guaranteed by types
- the questions asked and the answers, and where each answer went (property, `D…`, `INTENDED`); in a draft the assumptions made, with the number of entries in `assumptions.md`
- what is red and why (the expected failing property)
- next step: `/zdack:feature`, which ends by running the catalogue again: a question the new code raises goes back to the user
