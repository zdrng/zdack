# zdack pattern catalog

Every snippet compiles under the zdack lints. Full versions live in the template
(`template/` in the zdack installation, `../../template` relative to the `zdack` skill folder). Each pattern: **when**, **code**, **rule**.

## Contents
1. `Untrusted<T>` – raw input is quarantined
2. Newtype + smart constructor
3. `nutype` – newtypes via macro
4. `refined` – predicate in the type
5. One ID type per entity
6. `Secret<T>` – values that cannot leak
7. Capability – permissions as values
8. Witness – proof bound to a state snapshot
9. Typestate – invalid transitions don't exist
10. Enums with data instead of flags
11. Units and arithmetic without overflow
12. `NonEmpty<T>`
13. Idempotency keys
14. Typestate builders (`bon`)
15. Server core: `decide`/`apply` + spec + teeth
16. App core: `update`/`view`, effects as data
17. Negative proofs with `trybuild`
18. Finding spec gaps with mutation testing
19. Complete mediation – every read and write goes through the core
20. Atomic decision – a decision is committed only on the snapshot it was made on
21. Frame properties – every step changes only what it names
22. Noninterference – what one user is told never depends on another's data
23. Validating the spec – vacuity, outcome coverage and the catalogue of surprises

---

## 1. `Untrusted<T>`

**When:** Every value that enters from outside: HTTP bodies and headers, UI text fields, files, FFI, even data from your own server when it reaches the app.

```rust
#[derive(Clone, PartialEq, Eq)]
pub struct Untrusted<T>(T);                       // no getter, no Deref, redacted Debug

pub trait FromUntrusted<T>: Sized {
    type Error;
    fn from_untrusted(raw: T) -> Result<Self, Self::Error>;
}

impl<T> Untrusted<T> {
    pub const fn new(raw: T) -> Self { Self(raw) }
    /// The only way out: parse into a domain type.
    pub fn parse<U: FromUntrusted<T>>(self) -> Result<U, U::Error> { U::from_untrusted(self.0) }
}

// shell:
let title: Title = Untrusted::new(body.title).parse()?;
```

**Rule:** Shells wrap, cores parse. Every `impl FromUntrusted` is a parser and deserves review. Core signatures never take `String`/`u32` for domain concepts.

## 2. Newtype + smart constructor

**When:** Every business value with rules (email, amount, title).

```rust
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Title(String);                         // private field

impl FromUntrusted<String> for Title {
    type Error = TitleError;
    fn from_untrusted(raw: String) -> Result<Self, Self::Error> {
        let t = raw.trim();
        if t.is_empty() { return Err(TitleError::Empty); }
        if t.chars().count() > Self::MAX_CHARS { return Err(TitleError::TooLong); }
        Ok(Title(t.to_string()))
    }
}
```

**Rule:** Private field, exactly one way in, returns `Result`. No `pub` field, no `From<String>`, no `Default` if the default is invalid. Whoever holds a `Title` never checks it again.

## 3. `nutype`

**When:** Standard rules (length, range, trim, regex) where a hand-written parser is boilerplate. Serde deserialization runs through the same validation.

```rust
#[nutype(
    sanitize(trim, lowercase),
    validate(len_char_min = 3, len_char_max = 20),
    derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, AsRef, Serialize, Deserialize)
)]
pub struct Username(String);
```

**Rule:** Never enable `new_unchecked`. In a `no_std` core: `nutype = { version = "0.8", default-features = false }`, `use alloc::string::{String, ToString};` in the module, and add `nutype` to `allowed-deps` in `zdack.toml` – after asking the user (it is a runtime dependency of the core).

## 4. `refined`

**When:** The bound should be visible in the signature.

```rust
use refined::{Refinement, RefinementOps, boundable::unsigned::ClosedInterval};
pub type Percent = Refinement<u8, ClosedInterval<0, 100>>;
```

**Rule:** Stable features only. `implication`/`arithmetic` need nightly; `optimized` uses `unsafe`. Also a core runtime dependency → ask first.

## 5. One ID type per entity

```rust
macro_rules! typed_id { ($name:ident) => {
    #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
    pub struct $name(u32);
    impl $name {
        pub const fn from_raw(raw: u32) -> Self { Self(raw) }
        pub const fn get(self) -> u32 { self.0 }
    }
}}
typed_id!(UserId);
typed_id!(TodoId);
```

**Rule:** A `UserId` can never be passed as a `TodoId`. IDs carry no validity of their own; whether an ID refers to something is decided by the core (`NotFound`).

## 6. `Secret<T>`

```rust
#[derive(PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Secret<T>(T);
impl<T> Secret<T> {
    pub const fn new(value: T) -> Self { Self(value) }
    pub const fn expose(&self) -> &T { &self.0 }      // every call site is grep-able
}
impl<T> fmt::Debug for Secret<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result { f.write_str("Secret([REDACTED])") }
}
// no Display, no Clone, no Deref
```

**Rule:** Tokens, passwords, API keys, personal data that must not be logged. Zeroing memory (`zeroize`) and constant-time comparison belong in the shell.

## 7. Capability

```rust
pub struct Authenticated { user: UserId }         // no public constructor

impl Sessions {
    pub fn authenticate(&self, bearer: Option<&Secret<String>>) -> Actor { … }   // the only source
}

pub enum Request {
    Guest(GuestCmd),                              // GuestCmd has only `Log`
    User(Authenticated, UserCmd),                 // requires the proof
}
```

**Rule:** Created in exactly one place. "Guests can only log" is then a property of the type system, backed by a trybuild case. For tests and proofs: `#[cfg(any(test, kani))] pub(crate) fn assume(…)`.

## 8. Witness

**When:** An action is allowed only after a data-dependent check (ownership, funds, existence).

```rust
struct Owns<'s> { id: TodoId, by: UserId, todo: &'s Todo, _snapshot: PhantomData<&'s State> }

/// THE ownership rule: `found` is what the state holds under `id`.
fn owns(user: UserId, id: TodoId, found: Option<&Todo>) -> Result<Owns<'_>, DecideError> {
    match found {
        Some(todo) if todo.owner == user => Ok(Owns { id, by: user, todo, _snapshot: PhantomData }),
        Some(_) | None => Err(DecideError::NotFound),
    }
}

fn check_owner(s: &State, user: UserId, id: TodoId) -> Result<Owns<'_>, DecideError> {
    owns(user, id, s.todos.get(&id))
}

fn delete(proof: &Owns<'_>) -> Vec<Event> { vec![Event::Deleted { id: proof.id, by: proof.by }] }
```

Check → modify state → use the old proof is a borrow error (`E0502`). Time-of-check/time-of-use bugs cannot be written.

**Rule:** Events are created from proofs, never from raw IDs. Keep the rule itself (`owns`) apart from the lookup (`check_owner`): the rule takes one todo and is small enough for a Kani lemma over every user and todo ID (`only_the_owner_can_mutate_a_todo` in the template); the lookup in the `BTreeMap` is the model checker's. Reads use the same pattern with a `Sees` witness (pattern 19). A witness binds a proof to a snapshot inside `decide`; pattern 20 binds the whole decision to the transaction that commits it.

## 9. Typestate

```rust
pub enum Draft {}  pub enum Paid {}  pub enum Shipped {}
pub struct Order<S> { id: u64, _state: PhantomData<S> }
impl Order<Draft> { pub fn pay(self) -> Order<Paid> { … } }
impl Order<Paid>  { pub fn ship(self) -> Order<Shipped> { … } }
// Order::new(1).ship()  → E0599
```

**Rule:** For lifecycles inside one flow (connections, builders, multi-step operations). State from storage or the network is parsed into an enum (pattern 10) at the boundary first.

## 10. Enums with data instead of flags

```rust
// ❌ { loading: bool, error: Option<ApiFailure>, data: Option<Vec<TodoItem>> }
pub enum Remote<T> { NotAsked, Loading, Loaded(T), Failed(ApiFailure) }

// ❌ fn export(data, true)       ✅ fn export(data, Visibility::Private)
```

**Rule:** Each variant carries exactly the data that exists in that state. Exhaustive `match` without `_`, so a new variant turns every affected place into a compiler error – in Rust and, through the bindings, in Kotlin.

## 11. Units and arithmetic

```rust
pub struct Cents(u64);                            // money is never a float
impl Cents {
    pub fn checked_add(self, o: Self) -> Option<Self> { self.0.checked_add(o.0).map(Self) }
    pub fn checked_times(self, qty: u32) -> Option<Self> { self.0.checked_mul(u64::from(qty)).map(Self) }
    pub fn sum(items: &[Self]) -> Option<Self> { items.iter().try_fold(Self(0), |a, x| a.checked_add(*x)) }
}
```

**Rule:** `+ - * /` on numbers is forbidden by lint. `checked_*` makes failure visible, `saturating_*` clamps deliberately. `as` is forbidden → `From`/`TryFrom`. Physical units: `uom`; durations: `core::time::Duration`.

## 12. `NonEmpty<T>`

```rust
pub struct NonEmpty<T> { head: T, tail: Vec<T> }
impl<T> NonEmpty<T> {
    pub fn from_vec(items: Vec<T>) -> Option<Self> { … }
    pub const fn first(&self) -> &T { &self.head }        // always exists
    pub fn len(&self) -> NonZeroUsize { … }               // never zero
}
```

## 13. Idempotency keys

**When:** Every mutating command that may be retried (network!).

```rust
pub struct Envelope { pub key: IdempotencyKey, pub request: Request }

pub enum Accepted { Now(Vec<Event>), Retry(Vec<EventKind>) }   // carried out now, or told again

pub fn decide(s: &State, env: &Envelope) -> Result<Accepted, DecideError> {
    let claim = Claim::of(&env.request);                   // who asked for what, without the proof
    match s.key_use(claim.actor(), env.key) {              // the request this key was used for
        Some(first) if first.claim == claim =>             // a true retry: nothing more to do,
            return Ok(Accepted::Retry(first.told.clone())),   // told what the first one was told
        Some(_) => return Err(DecideError::KeyReused),     // the same key, another request
        None => {}
    }
    let mut events = decide_request(s, &env.request)?;
    let told = events.iter().map(|e| e.kind().clone()).collect();
    events.push(Event::new(EventKind::KeyUsed { key: env.key, claim, told })); // a rejected request keeps its key
    Ok(Accepted::Now(events))
}
```

**Rule:** The shell generates a fresh random key per user intent and reuses it on every retry of that intent. A key belongs to its requester: the state records `(actor, key)` with the request it was used for, a database has `UNIQUE (actor, key)` and stores the request (or an exact encoding of it) next to the key. The same requester, key and request is a retry: nothing happens, and it is told **exactly the original outcome**, whatever happened since (a create's retry the same ID, a retried complete of a todo deleted since the original success). A key exists so that a request whose answer was lost can be sent again safely; deciding the retry again on today's state would tell the client its earlier request failed when it did not. So the key's record holds what its request was told, and a database stores the response data next to the key. The same key with another request (another command, target, title or message) is refused (`KeyReused`, HTTP 422 as the IETF HTTPAPI `Idempotency-Key` draft specifies for a key reused with a different payload), never taken as a retry: a client bug or a reused key that would otherwise be told "done" for something that never happened. Compare the whole request, not a hash of it, unless a collision is acceptable. With one global key table, a key another user has used turns my request into a silent "retry" (and tells me that they used it): a flow between users that N1 catches (pattern 22); the reuse check is per requester too. Spec: "P8 a used key commits nothing", "P9 accepted uses the key", "P12 a key reused for another request is refused", "F9 a true retry gets the original outcome", all for the same requester; P2 requires the key record to name exactly this request and what it was told. Teeth: a key table without the requests (another request with a used key passes as a retry: P12), a store that refuses a true retry, a retry decided again on today's state, and a retry told nothing (F9), and a reuse check across requesters (N1). Keys that expire after a window are a named rule with the time in the `Envelope` (`operations.md`, section 9), never a cleanup job.

## 14. Typestate builders (`bon`)

```rust
#[derive(bon::Builder)]
pub struct Config { pub host: String, pub port: u16, #[builder(default = 5_000)] pub timeout_ms: u32 }
// .build() without .port(..) → compile error
```

**Rule:** For shell configuration and structs with more than three fields. (A runtime dependency: not in core crates without approval.)

## 15. Server core: `decide`/`apply` + spec + teeth

```rust
pub(crate) fn decide(s: &State, env: &Envelope) -> Outcome;                    // pure, total, read-only
pub(crate) fn apply(s: State, e: &Event) -> State;                             // pure, total, by value
pub(crate) fn query(s: &State, q: &QueryEnvelope) -> Result<View, QueryError>; // pure, total, reads

pub struct Ledger { /* private */ }                // the only way a shell reaches the three above
impl Ledger {
    pub fn transact<R>(&mut self, work: impl for<'tx> FnOnce(Tx<'tx>) -> R) -> R;   // writes (pattern 20)
    pub fn query<E>(&self, q: &QueryEnvelope,                                       // reads, answered
                    record: impl FnOnce(&Result<View, QueryError>) -> Result<(), E>)   // once logged
        -> Result<Result<View, QueryError>, E>;
    pub fn restore(journal: impl IntoIterator<Item = Entry>) -> Result<Ledger, RestoreError>;
    pub fn rerun(self) -> Rerun;                    // given up by value, to replay a request log
}
impl Rerun {                                         // no way back to a Ledger
    pub fn command<E>(&mut self, key: IdempotencyKey, claim: &Claim,
                      record: impl FnOnce(&Record) -> Result<(), E>) -> Result<Outcome, E>; // transact/decide/commit
    pub fn query(&self, reader: UserId, query: Query) -> Result<View, QueryError>;
}

pub type Decide = fn(&State, &Envelope) -> Outcome;
pub fn check_step(decide: Decide, before: &State, env: &Envelope) -> Result<(), &'static str>;
pub fn check_commit(before: &State, env: &Envelope, out: &Outcome, after: &State) -> Result<(), &'static str>;
pub type Ask = fn(&State, &QueryEnvelope) -> Answer;
pub fn check_query(ask: Ask, s: &State, q: &QueryEnvelope) -> Result<(), &'static str>;
pub type Replay = fn(State, &Entry) -> Result<State, Divergence>;
pub fn check_replay(replay: Replay, before: &State, entry: &Entry) -> Result<(), &'static str>;
pub type RerunStep = fn(State, IdempotencyKey, &Claim) -> (State, Outcome);
pub fn log_replays(rerun: RerunStep, log: &[Logged], s: &State) -> bool;     // F7
```

`check_step` is `decide` on `before`, committed onto `before`, judged by `check_commit`; `check_commit` judges any commit against the state it lands on, which is how atomicity is checked (pattern 20). `decide`, `apply` and `query` are crate-private: the spec and the model checker call them directly, shells go through the `Ledger`.

`model_check.rs` explores every reachable state of a small world (users × IDs × keys × depth) with `testkit::explore`, runs `check_step` on every transition and `check_query` on every query in every state. `spec_has_teeth` runs the same exploration on broken implementations and asserts that each is caught:

```rust
fn broken_noop(_: &State, _: &Envelope) -> Outcome { Ok(vec![]) }
#[test]
fn spec_has_teeth() {
    assert_caught("noop", check_with(broken_noop, query));
    assert_caught("permissive", check_with(broken_permissive, query));
    assert_caught("no_idempotency", check_with(broken_no_idempotency, query));
    assert_caught("rejects_all", check_with(broken_rejects_all, query));
    assert_caught("query_leaks", check_with(decide, broken_query_leaks));
    assert_caught("query_empty", check_with(decide, broken_query_empty));
}
```

`frame_has_teeth` does the same for side effects: each broken implementation does what was asked plus one change the spec does not name, and must be caught by that command's frame property (pattern 21).

Two more explorations check the commit path, the journal and the request log (pattern 20): two clients' requests interleaved against the real ledger, a non-atomic store and a store that logs after unlocking, and every real or forged journal entry against restore. `testkit::assert_caught_by(name, "P4", …)` asserts that a broken implementation is caught by the intended property, not by accident.

Add explicit boundary tests for values the small world never reaches (`u32::MAX`, maximum lengths) and Kani harnesses for whole value ranges. Kani proves value-level lemmas (the counter arithmetic, extracted into its own function), not whole steps over the state: see "Kani in practice" in `tooling.md`.

## 16. App core: `update`/`view`, effects as data

```rust
pub fn update(m: Model, e: &Event) -> (Model, Vec<Effect>);   // pure, total
pub fn view(m: &Model) -> ViewModel;                          // pure

pub enum Effect { Http { id: RequestId, call: ApiCall } }     // the shell executes it …
pub enum Event  { …, HttpDone { id: RequestId, result: ApiResult } }   // … and reports back
```

- Pending requests are tracked by `RequestId`; a response nobody waits for is ignored.
- **Stale answers.** Answers can arrive in another order than their requests left. IDs are issued in order, so the core knows which request came first: on every confirmed change (a create, completion or reopen) it records the counter (`Model::last_change`), and a list answer to a request with a lower ID (`RequestId::sent_before`) is stale: it may lack the change. A stale list is not shown; the core asks for the list once more instead. A change confirmed while a list load is in flight starts no reload of its own (at most one list load is in flight): that load comes back stale and reloads. Spec: P9 (a confirmation is recorded), P10 (the screen never shows a list older than a change the app has confirmed), F13 (a stale list is reloaded), frame U11 (at most one reload, the list and banner stay), I3; `model_check::confirmed_changes_end_in_a_fresh_list` answers everything in flight from every reachable state and checks that the screen ends with a list asked for after the latest change. This is client-side ordering only, no server push: a change made elsewhere shows after the next refresh. The shell must deliver every answer, late ones included (`references/bridge.md`).
- `ApiCall::CreateTodo { title: Title, .. }` – a create cannot carry an invalid title (trybuild case).
- `ViewModel::can_submit` is a spec property: "the button is enabled exactly when pressing it does something".
- The shell supplies randomness (idempotency keys) and time as event data.

App spec examples: no double submit, creates what the user typed, every effect tracked, loaded data never thrown away, no list older than a confirmed change shown, a failed first load stops the spinner. Frames (pattern 21): typing changes only the draft; a response nobody waits for changes nothing; a stale list changes only its reload; each event asks for no effect but the ones its footprint lists.

## 17. Negative proofs with `trybuild`

For every guarantee the type system gives, a case that must not compile:

```rust
// tests/ui/forge_authenticated.rs
fn main() { let _fake = server_core::Authenticated { user: domain::UserId::from_raw(1) }; }

// tests/compile_fail.rs
#[test]
fn illegal_code_does_not_compile() { trybuild::TestCases::new().compile_fail("tests/ui/*.rs"); }
```

`TRYBUILD=overwrite cargo test --test compile_fail` writes the `.stderr` snapshots; review and commit them.

Complete mediation has its own cases (pattern 19): `forge_event` (no `Event` from any `EventKind`), `forge_state` (mutate), `read_state` (fields and getters), `forge_view`, `call_apply`, `mutate_ledger`, `forge_ledger`. The commit boundary has its own (pattern 20): `forge_decision`, `decision_escapes`, `stale_decision`, `foreign_decision`, `commit_twice`. Lifetime cases fail in the borrow checker, not with an error code: their `.stderr` must show the brand (`Decision<'tx>` is invariant), not an unrelated error.

**Rule:** `trybuild`, not ```` ```compile_fail ```` doctests: doctests accept any error (codes are not checked on stable).

## 18. Finding spec gaps with mutation testing

**When:** Before every merge (`scripts/verify.sh --full`) and after every feature (`/zdack:gaps`). A mutant is a small change cargo-mutants makes to a core crate: a condition flipped (`>` → `>=`), an operator swapped, a match guard replaced by `true` or `false`, a match arm or a struct field deleted, a function body replaced by a default value (`0`, `None`, `vec![]`, `Ok(Default::default())`). If every test and the whole spec still pass, the mutant **survives**: the original and the mutant are both "correct", so what the code does at that point is decided by nobody. That is room for an effect the spec does not name, and zdack's goal is that nothing the core does is left unnamed.

**The rule.** Every mutant of a core crate is one of:
- **caught** – a test or a property fails;
- **rejected by the compiler** – its types rule it out (`Default::default()` for a type without `Default`);
- **a reviewed equivalence** – it cannot change anything a caller observes, and the user approved a sentence saying why.

`scripts/verify.sh --full` fails on anything else, naming each mutant (`MISSED crates/server-core/src/logic.rs:290:51: replace > with >= in decide_user`).

**A surviving mutant is a spec gap, not a test gap.** Close it with the rule that tells the code from the mutant, in the spec's own terms:

| What the mutant reveals | Closed by |
|---|---|
| no property speaks about it ("nothing says what happens to the counter when a create is refused") | a new I/P/F property, with its premise |
| a property speaks about it but allows both versions | a sharper property ("this todo is done", not "some todo is done") |
| a footprint names a place the step does not need | a narrower frame (U) |
| an outcome nobody required | a coverage statement: reached by the world, or an `X…` |
| a property exists, but the world never reaches the situation (a long message, a counter at its end) | a wider world, another start, or a boundary test that runs `check_step` there; Kani for value ranges |
| one user learns something about another | an `N…` probe, or a `D…` the user decides |

Never a test that only kills the mutant (`assert_eq!(fee(101), 1)` because a mutant changed `fee(101)`): it pins one value, states nothing a human reads in the spec, and the next mutant beside it survives. The spec flow applies (`/zdack:spec`): the user approves the sentence.

Worked example (the template, done once on purpose): a temporary arm in `decide_user`, `UserCmd::Log { message } if message.len() > 4096 => Ok(vec![])`, drops long log messages. Every check stays green, because the world logs only short messages; mutation testing reports `replace match guard message.len() > 4096 with false` (and `>` → `==`, `>` → `>=`) as missed. In plain words: nothing checks what happens to a long log message. F4 already says that logging always leaves exactly one entry, so the property is there and the world is too small: a boundary test that runs `check_step` on a 5,000-character message is red at once (`Err("F4 logging_is_recorded")`), and the arm goes (had it been intended, F4 would change, with the user's approval).

**Equivalent mutants** are rare and named one by one, never by a glob: an `exclude_re` entry in `.cargo/mutants.toml` (protected: the hook asks), one per line, a TOML literal string anchored with `^…$` (line and column as `\d+:\d+`, so a moved line does not stale it), under its own reason:

```toml
exclude_re = [
  # Equivalent: `len` is never 0 here (NonEmpty), so `>` and `>=` against 0 are the same test.
  '^crates/domain/src/non_empty\.rs:\d+:\d+: replace > with >= in NonEmpty<T>::split$',
]
```

"The tests do not notice" and "the spec does not care" are not reasons: then the spec is silent, and the user decides. `verify.sh` fails on an entry without its `# Equivalent:` comment and on one that removes no mutant (stale: the code changed, so the reason needs review again). cargo-mutants 27 does not apply `exclude_re` to struct-field deletions, so those are always caught, never excluded.

**What `verify.sh --full` checks** (step "Mutation testing of the core crates"; `scripts/verify.sh --mutants [--in-diff FILE]` runs the step alone):
1. **Teeth:** a throwaway crate whose test pins down one side of a branch, run with the project's settings, must report `replace fee -> u32 with 0` as missed.
2. **Nothing left out without a reason:** no `examine_re`/`examine_globs`, no `#[mutants::skip]` in a core crate, and every core file left out by `exclude_globs` is `spec.rs` or a `#[cfg(test)]`/`#[cfg(kani)]` module (the spec is reviewed by a human; tests and proofs are the checkers).
3. **Equivalences** justified and live, with the number of mutants each one removes.
4. **Every mutant tested, in the build that matters.** cargo-mutants writes replacements such as `vec![]`, `Box::new(…)` and `::std::iter::empty()`. In a `no_std` crate those names do not resolve, so the mutant would count as rejected by the compiler without ever being tested. The step tests a copy of the project whose core crates link `std`: that changes which names resolve, not what the code does (core purity and "Core imports nothing" check the real build). An unviable mutant whose only errors are unresolved names is reported as `UNTESTED`.
5. **A verdict for every mutant.** `.cargo/mutants.toml` runs the tests in release mode (as `verify.sh` does; the model checks take seconds there and close to a minute in debug), with lints capped (lints are clippy's job, so a mutant only a lint rejects is still tested), and with cargo-nextest stopping at the first failing test (`--max-fail=1:immediate`). A caught mutant therefore never waits for the slowest check, and a `TIMEOUT` means that no test failed in time: no verdict, red.
6. **One line per crate** (`✓ server-core: 71 mutants, 36 caught, 35 rejected by the compiler, 0 missed, 0 without a verdict`), then each `MISSED`, `TIMEOUT` and `UNTESTED` mutant; outcomes and each mutant's patch are in `target/mutants/<crate>/mutants.out/`.

In the template every mutant of the three core crates is caught or rejected by its types, with no equivalence. Building the gate closed five holes in the old step: four mutants that had counted as rejected by the compiler were never tested (`visible` and `load` returning `vec![]` in `read.rs`, `NonEmpty::into_vec` returning `vec![]`, `NonEmpty::iter` returning an empty iterator; all four are caught by existing properties: F5 and the catalogue's coverage, `props::non_empty_roundtrip`), and `is_key_used` replaced by `false` was a timeout (the noninterference check kept running after other checks had failed); with nextest's fail-fast it is caught in under a second. Earlier, the same tool found 12 gaps in the app core (completion progress, spinner behaviour, data loss on failed refresh) before they were closed.

**Limits.** Mutation testing shows that the tests and the spec notice the changes cargo-mutants makes, not every possible change: behaviour added beside the intended one (an extra write) is the frame properties' job. Mutants that only a type rules out leave that behaviour unexamined by this step (it is guaranteed by types, which is stronger). An equivalence is a reviewed claim, not a proof. Spec files are not mutated: a weakened spec cannot be detected by tests, which is why a human reads it.

## 19. Complete mediation – every read and write goes through the core

**When:** Always. Every access to every object is checked for authority, every time, and there is no path around the check (Saltzer and Schroeder, 1975). In zdack the check lives in the core, because only the core is proven. That includes reads: a list endpoint that runs `SELECT … WHERE owner = $1` in the handler has its permission check in unproven code.

**Writes: no bypass.** The shell holds a `Ledger` (pattern 20) but cannot touch its `State`, cannot make an event and cannot apply one:

```rust
pub struct State {                                  // no pub field, no pub getter
    pub(crate) todos: BTreeMap<TodoId, Todo>,
    // …
}
#[cfg(not(test))]
impl core::fmt::Debug for State {                   // a debug string is a read path too
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("State").finish_non_exhaustive()
    }
}

pub struct Event(EventKind);                        // sealed: private field, no public constructor
impl Event {
    pub(crate) const fn new(kind: EventKind) -> Self { Self(kind) }
    pub const fn kind(&self) -> &EventKind { &self.0 }   // shells read events, never make them
}
pub enum EventKind {                                // plain data, exhaustive matches in shells
    Deleted { id: TodoId, by: UserId },
    // … every variant, including new ones: nothing to remember per variant
}

pub(crate) fn apply(s: State, e: &Event) -> State;   // crate-private: only `Tx::commit` applies
```

The seal is structural: a shell can write down any `EventKind` (it does, to read its journal back), but nothing outside the core turns one into an `Event`, and only an `Event` changes state. A new variant is sealed the moment it exists. (Before 0.3.0 the template put `#[non_exhaustive]` on every variant by hand; nothing enforced that a new one got it.) The only events that exist are the ones `decide` made from a capability or a witness, and `State` changes only when a ledger transaction commits them.

**Reads: a pure query path, separate from `decide`.** Same capability, its own witness, no events:

```rust
pub enum Query { MyTodos, Todo { id: TodoId } }
pub struct QueryEnvelope { pub reader: Authenticated, pub query: Query }   // guests read nothing
pub enum QueryError { NotFound }                    // foreign and missing look the same

pub enum Load { TodosOwnedBy(UserId), Todo(TodoId) }           // what to fetch, as data
pub struct Row { pub id: TodoId, pub owner: UserId, pub title: Title, pub done: bool }

#[non_exhaustive]                                   // only the core builds a view
pub struct TodoView { pub id: TodoId, pub title: Title, pub done: bool }

struct Sees<'r> { row: &'r Row }                    // witness: "the reader may see this row"

/// THE visibility rule, the only way to a `Sees`, and so to a `TodoView`.
fn sees(reader: UserId, row: &Row) -> Option<Sees<'_>> {
    (row.owner == reader).then_some(Sees { row })
}

pub fn needs(q: &QueryEnvelope) -> Load;                                   // what to load
pub fn answer(q: &QueryEnvelope, rows: &[Row]) -> Result<View, QueryError>; // checks every row
pub(crate) fn query(s: &State, q: &QueryEnvelope) -> Result<View, QueryError> {  // in memory,
    answer(q, &load(s, needs(q)))                                                 // as `Ledger::query`
}
```

`query` takes `&State` and returns no events, so "a read changes nothing" is guaranteed by types. Every read path, in memory or from a database, ends in `answer`, and every row in `answer` passes `sees`: a loader that fetches too much cannot leak.

**Spec.** Every query gets a visibility P and an F property, judged by `check_query` in every reachable state:

```rust
/// P7 – A view contains only todos the reader owns, exactly as they are stored.
pub fn view_only_visible(s: &State, q: &QueryEnvelope, ans: &Answer) -> bool;
/// P10 – A view answers the question asked: a list for the list; for one todo, that todo or
/// `NotFound`. With P7, a foreign todo and a missing one get the same answer.
pub fn view_answers_query(q: &QueryEnvelope, ans: &Answer) -> bool;
/// F5 – The owner sees their own todos: the list holds each of them once, in ID order, and
/// asking for one of them by ID finds it.
pub fn owner_sees_own(s: &State, q: &QueryEnvelope, ans: &Answer) -> bool;
```

Teeth: a query that leaks (skips `sees`) is caught by P7, one that returns nothing by F5, one that answers a foreign todo differently from a missing one by P10. A positive test runs the whole model check with a loader that fetches every row: it must stay green.

**Proofs.**
- trybuild: `forge_event` (no `Event` outside the core, from any `EventKind`), `call_apply`, `forge_state` and `mutate_ledger` (no field can be assigned), `forge_ledger`, `read_state` (no field, no getter), `forge_view`, plus `forge_authenticated`.
- Kani, as value-level lemmas over one todo or two rows (not over the `BTreeMap` state, see `tooling.md`): `only_the_owner_can_mutate_a_todo` over `owns`, `a_guest_can_only_log` over `decide_guest`, `a_view_never_contains_a_foreign_todo` over `visible` and `answer`.
- An integration test (it links the crate as a shell does) shows that `format!("{ledger:?}")` is `Ledger { state: State { .. } }`.

**The authentication point.** One step of authority is in the shell and unproven: turning a credential on the wire into an `Actor`. Keep it in one small function that every read and write handler calls, and test it (registered token, unknown token, no header, other scheme, malformed header):

```rust
/// THE AUTHENTICATION POINT – the only place where a credential becomes an `Actor`.
fn authenticate(sessions: &Sessions, headers: &HeaderMap) -> Actor {
    let token = headers
        .get(AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.split_once(' '))
        .filter(|(scheme, _)| scheme.eq_ignore_ascii_case("bearer"))
        .map(|(_, token)| Secret::new(token.to_owned()));
    sessions.authenticate(token.as_ref())
}
```

**Rule:** No handler reads or changes state, storage or the event log except through a core function. Events are sealed by their type (`pub struct Event(EventKind)`), not per variant; each new view type is `#[non_exhaustive]` and built from a witness; each new query has its visibility P and F property and a broken implementation in the teeth test. With a database, the shell runs what `needs` asks for and passes every row to `answer` (see `operations.md`, section 11). The state itself lives in a core-owned `Ledger` and changes only through its commit boundary (pattern 20).

## 20. Atomic decision – a decision is committed only on the snapshot it was made on

**When:** Always, for every write. Two requests that run at the same time must behave as if they ran one after the other. A shell that locks the state, decides, unlocks, and locks again to write commits a decision onto a state that changed in between: two creates get the same ID (lost update), a request and its retry are both carried out (a key used twice), a complete lands on a todo deleted in between. Holding the lock over decide and apply avoids this only by convention; here the types make the other shape impossible.

**Three decisions, all in the core:**
- **The decision logic is read-only.** `decide` gets `&State` (or `&Facts`), never `&mut`.
- **State changes only by value, through events.** `apply(State, &Event) -> State` is crate-private.
- **Exclusivity lives only at the commit boundary.** A transaction is the only holder of `&mut`; it lends `decide` only `&`. A decision is branded with its transaction, only that transaction commits it, and committing consumes both.

```rust
/// Invariant lifetime brand: `Decision<'a>` is `Decision<'b>` only when `'a` is `'b`.
type Brand<'tx> = PhantomData<fn(&'tx ()) -> &'tx ()>;

pub struct Ledger { state: State }                    // private, no Clone, redacted Debug
pub struct Tx<'tx> { ledger: &'tx mut Ledger, brand: Brand<'tx> }
#[must_use]
pub struct Decision<'tx> { envelope: Envelope, outcome: Outcome, brand: Brand<'tx> }

impl Ledger {
    /// Exclusive (`&mut self`), and generic over the brand: every transaction gets its own.
    pub fn transact<R>(&mut self, work: impl for<'tx> FnOnce(Tx<'tx>) -> R) -> R {
        work(Tx { ledger: self, brand: PhantomData })
    }
}

impl<'tx> Tx<'tx> {
    pub fn decide(&self, envelope: &Envelope) -> Decision<'tx> {     // `&self`: read-only
        Decision { envelope: envelope.clone(), outcome: decide(&self.ledger.state, envelope), brand: PhantomData }
    }
    /// Record first (every decided request: its log line, and its journal entry if it is carried
    /// out); apply and return the outcome only if that succeeded (write-ahead). Consumes both.
    pub fn commit<E>(self, decision: Decision<'tx>, record: impl FnOnce(&Record) -> Result<(), E>)
        -> Result<Outcome, E> {
        let Decision { envelope, outcome, .. } = decision;
        record(&Record::of(&envelope, &outcome))?;        // nothing counts before this succeeded
        if let Ok(accepted) = &outcome {
            self.ledger.state = apply_all(take(&mut self.ledger.state), accepted.events());
        }
        Ok(outcome)                                       // the answer is the committed result
    }
}
```

```rust
impl Store {                          // shell: `Mutex<Store { ledger, journal, log }>`
    fn execute(&mut self, envelope: &Envelope) -> Result<Outcome, Unrecorded> {
        let (journal, log) = (&mut self.journal, &mut self.log);
        self.ledger.transact(|tx| {
            let decision = tx.decide(envelope);              // `decide` sees `&State`, read-only
            tx.commit(decision, |record| write_ahead(journal, log, record)) // entry, then line
        })
    }
}
// the Mutex is how the shell gets the `&mut Ledger` that `transact` needs
let outcome = app.store.lock()?.execute(&envelope);
```

Why each part is needed:
- `&mut self` on `transact`: a shell that shares the ledger between requests must lock it (or give it one owner task); shared mutation does not compile without `unsafe`, which the lints forbid.
- `for<'tx>`: the closure must work for every brand, so its result type cannot name one. A decision cannot be returned (`decision_escapes`) or smuggled out through a captured variable to be committed later (`stale_decision`).
- The invariant brand: with a plain lifetime, two open transactions on two ledgers unify their lifetimes and a decision of one commits in the other; `foreign_decision` compiles with `PhantomData<&'tx ()>` and fails with the invariant brand. The witness `Owns<'s>` (pattern 8) uses a plain borrow, which is enough there because it borrows the one state.
- `commit(self, …)`: one commit per transaction (`commit_twice`).
- Private fields: no `Decision`, no `Ledger` from outside (`forge_decision`, `forge_ledger`, `mutate_ledger`); no `apply` from outside (`call_apply`); no reading what a decision came to (`unrecorded_answer`), so the only answer a shell has is the one `commit` returns after the record.

**Record before apply (write-ahead).** After `decide` nothing has happened: a `Decision` is data. The order is decide → record → apply → answer, and `commit` enforces it: it hands the `Record` (key, claim, outcome; `Record::entry()` is the journal entry of a request carried out now) to the shell's `record` for every decided request, applies only on `Ok`, and returns the outcome only then. A record that fails changes nothing and answers nothing: the client gets 503 and retries with the same key, which is decided afresh because nothing happened. The shell writes the journal entry first (it can be cut back) and the log line last (it cannot); a failed line takes the entry back, and an entry that cannot be taken back fences the store until a restart (`operations.md`, sections 5 and 9). Reads are recorded too: `Ledger::query(&q, record)` answers only once the line is written. Spec: **P13** `unrecorded_is_not_carried_out` (neither applied nor answered), **U7** `unrecorded_changes_nothing` (state and journal as before), judged by `judge_record` in the concurrency model, where every commit's record is written, fails at the journal, or fails at the log line. Teeth: a store that applies before recording and one that answers after a failed record (P13), one that keeps the entry of a failed record (U7).

**The journal and restore.** Every request carried out becomes one `Entry { key, claim, events }`: the idempotency key, the request as a claim (`Claim::User(UserId, UserCmd)`, without the proof of login) and the events as plain `EventKind`s. It is part of the `Record` that `commit` hands to the shell before it applies anything. At startup `Ledger::restore(entries)` decides every entry's claim again, on the state restored so far, and accepts it only if the core decides exactly the stored events (`Divergence::{Rejected, Retry, OtherEvents}` otherwise). So a restored ledger is a state the core can reach, whatever the storage holds, and a shell cannot load events of its own making. What restore cannot know is whether a claim is authentic: whoever can write the journal can claim any user. That trust boundary is the storage's (`operations.md`, section 5).

**Spec and model checking.**
- `check_commit(before, env, out, after)` judges a commit against the state it lands on, with every P and F property of a step.
- Concurrency model: two clients, each request in two steps (it arrives, it is committed), every interleaving explored. The real ledger store decides inside `transact`, so its decision is always on the state the commit lands on; it passes. A deliberately non-atomic store (decide on arrival, commit later onto the then-current state) is caught in `a_non_atomic_store_is_caught`: by P4 (lost update), P8 (a key used twice) and P3 (a complete after a delete), each asserted with `assert_caught_by`.
- After every step the journal must restore to the state: **F6** `journal_restores`. A restore that refuses everything is caught by F6.
- Restore model: every real or forged entry of a small world, in every state restore can reach, judged by `check_replay`: **P11** `restore_applies_stored` (it applies exactly what the entry stores) plus every property of `check_commit` for the claimed request. A restore that trusts the storage is caught; one that re-decides but applies its own events instead of the stored ones is caught by P11.
- Kani: `a_journal_claim_names_exactly_the_decided_request` (for every user and todo ID, the journaled claim names the requester and the command, and restore rebuilds that request). The request log records the same `Claim::of`.
- Shell, **tested**: N threads send duplicate and conflicting requests to the real store; afterwards one create per key (whose ID every thread is told), unique IDs, one winning delete, nothing after it, every foreign request refused, and the journal file restores to a ledger that answers the same. A forged journal line stops the start. A failing log writer gives 503 and an unchanged state and journal, and the retry then succeeds once; a read-only journal gives 503 and a `not_persisted` line; a journal that cannot be cut back fences the store.

**The request log and replay.** The journal holds what was accepted; the request log holds every request that reached the core, accepted or not, as its `Record { key, claim, outcome }`, written inside the commit, before the request counts. `Ledger::rerun(self) -> Rerun` gives a ledger up by value (no `Clone`, no way back: trybuild `rerun_serves`), and `Rerun::command(key, &claim, record)` decides and commits each logged request again through `transact`/`decide`/`commit`; `record` fails for a line logged as not persisted, as it did. So replay is the production path, and a claim taken from a log never changes a ledger that serves requests.
- **F7** `log_replays`: rerunning the log from the initial state gives every line its logged outcome and ends in the current state. The concurrency model folds each line into what the log reruns to (`rerun_line`) and checks F7 whenever nothing is in flight. A store that writes the log line after releasing the lock is caught by F7 (two racing creates log their IDs the other way round), and so is a rerun that does not use the logged key (a logged retry is carried out again).
- Shell, **tested**: every logged line reads back through the border's parsers to the same key and claim (property test), random sessions replay, the log of N racing threads replays, a changed outcome is reported at its line, a line of another build is refused (`operations.md`, sections 3 and 6).

**With a database** the shape is the same: facts are loaded only through a transaction, events written only through the same transaction, and `commit(self)` consumes it (`operations.md`, section 9). That the decision is bound to its transaction is guaranteed by types; that the database isolates the transaction (isolation level, `SELECT … FOR UPDATE`, optimistic versions, a `UNIQUE` key on the idempotency key) is outside the proof and stays **tested**.

**Rule:** Shells get the state only as a `Ledger`: writes through `transact` → `decide` → `commit`, reads through `Ledger::query`, startup through `Ledger::restore`, replay through `Ledger::rerun`. Never hand `decide` a `&mut`, never apply events outside `commit`, never keep a decision outside its transaction. Each new event or command variant needs its journal and log format and its `--emit-test` rendering in the shell (the exhaustive matches show where), and the record (journal entry and log line) is written before the commit applies.

What this does not cover: a shell can drop its ledger and start from `Ledger::default()` (a reset), or skip persisting; the core cannot tell that memory or a disk went away. A reset that keeps writing to the old journal is caught at the next start as soon as the second history disagrees with the first (an ID issued again: `OtherEvents`; a key used again: `Retry`); durability itself is the storage's and tested.

## 21. Frame properties – every step changes only what it names

**When:** Always, for every command and every app event. I/P/F properties say what must happen and what must never happen; they do not say "and nothing else". An implementation that completes todo 1 and also renames todo 2, resets a counter, records the key of a refused request, or sends a request twice passes all of them. Specification languages call this the frame problem (Dafny `modifies`, JML `assignable`, TLA+ `UNCHANGED`, Event-B). In zdack the frame is a property kind of its own: **U…**, for "unchanged".

**Declared once per command, checked by one generic function:**

```rust
pub enum Place { Todo(TodoId), Done(TodoId), Deleted(TodoId), Key(Option<UserId>, IdempotencyKey), NextId }
pub struct Footprint { pub rule: &'static str, pub places: Vec<Place> }

/// Exhaustive over commands: a new command does not compile without its frame.
pub fn footprint(before: &State, env: &Envelope, out: &Outcome) -> Footprint {
    let refused = Footprint { rule: "U5 refused_changes_nothing", places: vec![] };
    if out.is_err() || key_used(before, env) { return refused; }   // this requester's key
    let key = Place::Key(actor_of(&env.request), env.key);
    match &env.request {
        Request::User(who, UserCmd::Complete { id }) if owned_by(who, id) => Footprint {
            rule: "U2 complete_changes_only_its_status",
            places: vec![Place::Done(*id), key],
        },
        // … one arm per command; a refused one (foreign, missing, no ID left) is `refused`
    }
}

/// Before and after are equal once the footprint's places are blanked out in both.
pub fn changes_only(fp: &Footprint, before: &State, after: &State) -> bool {
    outside(before, &fp.places) == outside(after, &fp.places)
}
fn outside(s: &State, places: &[Place]) -> State {   // exhaustive over `Place`
    let mut rest = s.clone();
    for place in places {
        match place {
            Place::Done(id) => { if let Some(t) = rest.todos.get_mut(id) { t.done = false; } }
            Place::Key(actor, key) => { rest.used_keys.remove(&(*actor, *key)); }
            // … one line per place
        }
    }
    rest
}

// in check_commit (server) and check_step (app):
let frame = footprint(before, env, out);
(changes_only(&frame, before, after), frame.rule),
```

Why it is shaped this way:
- **Forgetting is impossible.** A new command is a compile error in `footprint`. A new state field (or a new field of a todo) is compared by `changes_only` unless a place blanks it, so the first step that changes it makes the model check red, naming the frame. Default: unchanged.
- **The rules decide the footprint, not the implementation.** It is computed from the state before and the request: a complete of a foreign or missing todo has an empty footprint even if an implementation "accepts" it with nothing but its key. It narrows to nothing when the implementation itself rejected (that was P6, "a rejected request changes nothing"; it is U5 now).
- **Granularity is what a human means.** "Complete changes only the status of this todo": `Done(id)`, not the whole todo. `Todo(id)` for a todo that appears or disappears, `Deleted(id)` for its tombstone, `Key(actor, key)` for the requester's idempotency record, `NextId` for the counter. The sentences go on `changes_only`, one per `U…`, in plain words.
- **Frames constrain, P and F demand.** A frame says only what may change. That the status becomes `true` is F2; that a retry decides nothing is P8; that a retry changes nothing is its frame (U5).
- **The app core adds effects.** An app footprint also lists the effects the event may return, each at most once: `effects ⊆ footprint.effects` as a multiset. "Pressing add starts at most one create request, with exactly what was typed": `effects: vec![Effect::Http { id: next, call: CreateTodo { title, key } }]`.
- **Reads have no frame.** `query(&State, …)` and `view(&Model)` cannot change anything: guaranteed by types. **The journal's frame is F6**: an entry for a refused request, a retry or a second copy does not restore.

**Teeth.** `frame_has_teeth` in `model_check.rs` runs broken implementations that do what was asked plus one side change, each asserted with `assert_caught_by(name, "U…", …)`. Side changes are written where they happen: into `decide` (extra events: a "complete all"), into `apply` (completing also retitles; every key also bumps the counter), into a store via `check_commit` (keeps the key of a rejected request; burns an ID from a sequence on a refusal), and into `update` (typing dismisses the banner; a reload asked for twice).

**Kani.** Prove the frame rules that are per-value: `completed(&Todo) -> Todo` changes only `done` (`completing_changes_only_the_status`). That a step touches no other entry of a `BTreeMap` is the model checker's; `apply` over a two-entry map ran for minutes under Kani without finishing.

**Rule:** Every command and every app event has a frame property, declared as an arm of `footprint`, with its sentence on `changes_only`, and at least one side change in `frame_has_teeth` caught by it. A red frame property is a side effect: remove it. Widening a footprint is a spec change and needs the user's approval: a wider frame is a weaker spec.

## 22. Noninterference – what one user is told never depends on another's data

**When:** As soon as a core holds data of more than one user (or tenant, or role). Single-state rules ("a view contains only the reader's todos", P7; foreign and missing are both `NotFound`; `Secret<T>`) do not catch indirect flows: a refusal that differs between a foreign and a missing todo, an error that depends on someone else's todo, an ID that counts other users' actions, an idempotency key another user can use up. An unintended flow is a side effect on another user's knowledge, and zdack names every effect. The property is noninterference (Goguen and Meseguer, 1982): run the same requests of user A in two worlds that differ only in what A may not see; A must be told the same. It is a property of two runs at once, a hyperproperty (Clarkson and Schneider, 2010), so it gets its own letter: **N…**. What is allowed to flow is declared, by name: **D…** (declassified).

**Declared once, in `spec.rs`:**

```rust
pub type Observer = Option<UserId>;                  // None = the guests, one observer

/// D1 – A user who creates a todo learns how many todos were created before it, by anyone …
pub fn todos_created(s: &State) -> usize { s.todos.len().saturating_add(s.deleted.len()) }
pub struct Released { pub todos_created: usize }     // every D…, and nothing else

/// Everything of a state an observer may know: two states with the same `Seen` are the same for them.
pub struct Seen { pub todos: Vec<(TodoId, Title, bool)>, pub keys: Vec<IdempotencyKey>, pub released: Released }
pub fn seen_by(s: &State, observer: Observer) -> Seen;

pub enum Act { Request(Envelope), Query(QueryEnvelope) }
pub enum Told { Outcome(Outcome), Answer(Answer) }  // everything the core hands back
pub fn told(step: Step, ask: Ask, s: &State, acts: &[Act]) -> Vec<Told>;

/// N1 – in two states that are the same for an observer, the same acts tell them the same.
pub fn others_data_never_shows(o: Observer, left: (&State, &[Told]), right: (&State, &[Told])) -> bool {
    seen_by(left.0, o) != seen_by(right.0, o) || left.1 == right.1
}
/// N2 – others acting in between changes nothing the observer is told, while D… released the same.
pub fn others_actions_never_show(left: (&[Released], &[Told]), right: (&[Released], &[Told])) -> bool {
    left.0 != right.0 || left.1 == right.1
}
```

**Checked over pairs, in `model_check.rs`:**

```rust
let worlds = testkit::reachable(State::default(), &envelopes, BOUNDS, |s, env| step(s, env).1)?;
for observer in OBSERVERS {                          // every user, and the guests
    testkit::noninterference(
        &worlds,
        &probes_of(observer),                         // their requests and queries, and pairs of them
        |s| spec::seen_by(s, observer),               // groups: states that are the same for them
        |s, acts| spec::told(step, ask, s, acts),
        |l, tl, r, tr| spec::check_noninterference(observer, (l, tl), (r, tr)).map_err(Into::into),
    )?;
}
```

`testkit::noninterference` groups the reachable states by what the observer may know and compares every state of a group with its first, for every probe; a violation (`Failure::Leak`) shows both states and their shortest traces. N2 runs two worlds side by side through `testkit::explore`: the observer acts in both, everyone else in both, in one, or in the other; at each observer step the two runs must tell the same, until what `D…` released differs (from then on the observer has learned something declared and may act on it).

Why it is shaped this way:
- **Private by default.** `Seen` lists what an observer may know; everything else is private. A new kind of data (a shared list, an attachment) is invisible to others until `seen_by` says otherwise, so forgetting it makes N1 stricter, not weaker.
- **Declassification is explicit and exact.** A flow that remains is a field of `Released` with a `D…` sentence the user approved. It is defined from the data in plain terms ("how many todos were created"), not from the implementation (`next_id`): an ID scheme that also counts completions has the same `todos_created` in two worlds and different IDs, and N1 catches it. A test removes each `D…` once and shows that the real implementation is then caught: the declaration is needed, and it is the only one.
- **Remove a flow when it is cheap, declare it otherwise.** The template found two flows. Idempotency keys were one global table, so another user's key made a request a silent "retry" (and told the requester that the key was used): removed by design, keys are per requester (pattern 13). Todo IDs come from one counter for everyone, so a new ID tells how many todos were created before it: declared as D1, because per-user or random IDs change the ID type, the journal, both shells and the bridge. Report every flow found; the user decides on the declared ones.
- **Observations are the core's outcome.** `Told` is everything the core returns (events, refusals, views); a shell shows a part of it. Timing, response size, headers and log lines are outside the model (`operations.md`, section 13).
- **Reads are pinned by P7, P10 and F5.** With today's views a query has exactly one correct answer, so a leaking query is caught by P7 first; N1 catches it too, and keeps doing so when a view gains fields.

**Teeth.** `noninterference_has_teeth` runs broken implementations that pass every I/P/F/U property (asserted with `assert_holds(check_with(…))`) and leak, each caught by N1 (or N2) with `assert_caught_by`: a foreign todo refused with another error than a missing one, a refusal that depends on whether another user's todo is done, an `apply` whose IDs skip one per completed todo, idempotency keys shared by everyone, and a query that shows every todo.

**Kani.** Prove the per-value rule: what the ownership rule (`owns`) and the read filter (`visible`, `answer`) say about a todo the actor does not own does not depend on that todo (every owner, ID and done flag); it is the answer for a missing one (`a_foreign_todo_tells_nothing`). Whole states, lists and titles are the model checker's.

**Rule:** Every core with data of more than one user has `seen_by`, `told`, N1 and N2, checked for every observer, and `noninterference_has_teeth`. Every flow that remains is a `D…` in `Released`, in plain words, approved by the user, with a test that it is real. Never widen `Seen` or `Released` to make a check green without the user's approval: that declares a leak.

## 23. Validating the spec – vacuity, outcome coverage and the catalogue of surprises

**When:** Always, in every core with a `spec.rs`. Verification shows that the code meets the spec; it cannot show that the spec says what the human means. A property can be true without ever being checked, an outcome can be possible without anyone having seen it, and behaviour can be allowed without anyone having decided it. zdack's goal is that every effect is either named in the spec or put to the human as a question, never silently allowed. Three aids from model-checking practice: vacuity checking (Beer et al., 1997; a property is vacuous when it holds only because its premise never does), coverage (which input reaches which outcome), and scenario exploration (Alloy's instances, TLA+ traces: show the human what the spec permits).

**Every property says when it speaks:**

```rust
pub enum Verdict { Holds, Violated, NotApplicable }        // domain::Verdict

/// F2 – The owner can always complete their todo.
pub fn owner_can_complete(before: &State, env: &Envelope, after: &State) -> Verdict {
    let Request::User(who, UserCmd::Complete { id }) = &env.request else {
        return Verdict::NotApplicable;                       // not a complete: says nothing
    };
    let owner = before.todo(*id).is_some_and(|t| t.owner == who.user());
    Verdict::when(owner && !key_used(before, env), after.todo(*id).is_some_and(|t| t.done))
}
/// P5 – Deleted stays deleted. Forever.
pub fn deleted_stays_deleted(before: &State, after: &State) -> Verdict {
    let stays = |id| after.deleted.contains(id) && !after.todos.contains_key(id);
    Verdict::every(before.deleted.iter().map(stays))           // nothing deleted yet: n/a
}

pub fn judge_commit(before, env, out, after) -> Vec<(Verdict, &'static str)>;   // every property, named
pub fn check_commit(before, env, out, after) -> Result<(), &'static str> {
    first_violated(&judge_commit(before, env, out, after))
}
pub const FRAMES: [&str; 5] = [U1, U2, U3, U4, U5];         // every arm of `footprint`, so an unreached one shows
```

A `bool` property turned into a `Verdict` keeps every violation: only its `true` is split into "held" and "did not apply". That is why it cannot opt out silently: there is no `bool` in `check_commit` any more, and returning `Holds` without the premise is visible in review.

**Vacuity, in `model_check.rs`:** the main world runs as a `testkit::survey`, which explores like `explore` and records, per label, the shortest trace that shows it. Each step's verdicts become labels (`testkit::judged`: `Judged(name)` always, `Applied(name)` when the premise held). `assert_applied(sightings)` fails, naming every property judged but never applied, with the explanation "the world is too small, or the property can never trigger". The sightings of all worlds of the model check count together (main, boundary start, restore, concurrency). `vacuity_has_teeth` takes an input out of the world (deletes, ticks) and requires `assert_vacuous(name, "P5", …)`. `testkit::noninterference` fails as `Vacuous` when it compared no two states.

**Outcome coverage, declared in `spec.rs`:**

```rust
pub enum Command { GuestLog, Create, Complete, Delete, Log }      // Command::of(&Request), exhaustive
pub enum Came { Done, NothingToDo, Retry, Refused(DecideError) }  // Came::of(before, env, out)

/// X3 – Only a create takes an ID, so only a create is refused for want of one.
const X3: &str = "X3 only_a_create_runs_out_of_ids";
pub const fn request_ruled_out(command: Command, came: Came) -> Option<&'static str> {
    match (command, came) {                                         // no catch-all
        (GuestLog | Create | Complete | Delete | Log, Done | Retry)
        | (Complete, NothingToDo | Refused(NotFound))
        | (Delete, Refused(NotFound))
        | (Create, Refused(IdSpaceExhausted)) => None,              // must be reached
        (GuestLog | Create | Delete | Log, NothingToDo) => Some(X1),
        (GuestLog | Create | Log, Refused(NotFound)) => Some(X2),
        (GuestLog | Complete | Delete | Log, Refused(IdSpaceExhausted)) => Some(X3),
    }
}
```

Each step also records `Reached((kind, outcome))`. `assert_covered(worlds, universe, ruled_out)` reports what is missing (neither reached nor ruled out), contradicted (ruled out but reached, with the shortest trace) and unlisted (reached, but not in `ALL`). The kinds embed the error enums (`Refused(DecideError)`), so a new refusal is a new column, and the `match` does not compile until every combination with it is decided. A combination the small world cannot reach is reached from another start, not exempted: the template's server explores again from a state with one ID left, which is how a create refused for want of an ID gets a trace (before, only a boundary unit test touched it). `coverage_has_teeth` drops that start (the combination is reported missing) and runs an implementation that refuses a foreign todo as "exhausted" (it passes every single-run property, a leak only N1 sees, and contradicts X3). In the app core, `Input × Reaction` (nothing, a changed screen, each kind of call) and `ruled_out` play the same roles; `broken_tick_burns_an_id` stays inside its frame and contradicts X4.

**The catalogue, `catalogue.rs` (test-only):**

```text
cargo test --release -p server-core catalogue -- --nocapture
  complete   done                 u1 creates [k1] → u1 completes #0 [k2]
             nothing to do        u1 creates [k1] → u1 completes #0 [k2] → u1 completes #0 [k3]
  …
  Q4 [key-reused create, complete, delete or log] A create, complete, delete or log sent with a key
     its sender already used for a different request is taken as a retry of that request:
     accepted, and nothing happens. Intended?
       u1 logs [k1] → u1 creates [k1]
```

(The template's user answered "not intended": P12 refuses such a request as `KeyReused`, and the lens no longer finds it.)

Questions are derived, not picked: each **lens** looks at every transition of the world (or every pair of inputs) for one kind of surprise, and the survey gives the shortest trace. Server lenses: **after-end** (a request about a deleted item is accepted), **key-reused** (a retry whose key was first used for a different request, found with a history variable: the explored state also remembers what each key was first used for), **nothing-to-do** (accepted, key used up, nothing changes), **one-way** (a part of the state that steps change in one direction only and no property states it), **order** (two requests of two different requesters whose order changes what they are told). App lenses: **ignored** (an action the screen offers comes to nothing, and the user is not told why), **order** (two answers in flight whose order leaves a different screen or different requests in flight). A new kind of entity usually needs no new lens; a new kind of surprise does.

Every answer goes into `spec.rs`, with the user's approval: "not intended" becomes a property (and the lens stops finding it), a flow to another user a `D…`, "intended" an entry in `INTENDED` (`Intended { question, answer }`). The catalogue lists answered questions as answered, and fails on a note whose question no longer comes up: the behaviour changed, so the note is stale.

**Rule:** Every property returns a `Verdict` with its premise explicit; every frame rule is in `FRAMES`; every input kind × outcome kind is reached or ruled out by an `X…`; `no_property_is_vacuous`, `every_outcome_is_reached_or_ruled_out` (app: `every_reaction_…`) and their teeth tests run in every model check. A red vacuity or coverage check is fixed by extending the world (an input, depth, a start), never by deleting a property or ruling an outcome out without the user. `/zdack:spec` runs the catalogue before approval and puts its questions to the user; an open question is reported, never answered by the agent.
