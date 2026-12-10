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

**Rule:** Events are created from proofs, never from raw IDs. Keep the rule itself (`owns`) apart from the lookup (`check_owner`): the rule takes one todo and is small enough for a Kani lemma over every user and todo ID (`only_the_owner_can_mutate_a_todo` in the template); the lookup in the `BTreeMap` is the model checker's. Reads use the same pattern with a `Sees` witness (pattern 19).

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

pub fn decide(s: &State, env: &Envelope) -> Result<Vec<Event>, DecideError> {
    if s.is_key_used(env.key) { return Ok(vec![]); }      // a retry of something already done
    let mut events = decide_request(s, &env.request)?;
    events.push(Event::KeyUsed { key: env.key });          // a rejected request keeps its key
    Ok(events)
}
```

**Rule:** The shell generates a fresh random key per user intent and reuses it on every retry of that intent. Spec: "P8 retry is a no-op", "P9 accepted uses the key".

## 14. Typestate builders (`bon`)

```rust
#[derive(bon::Builder)]
pub struct Config { pub host: String, pub port: u16, #[builder(default = 5_000)] pub timeout_ms: u32 }
// .build() without .port(..) → compile error
```

**Rule:** For shell configuration and structs with more than three fields. (A runtime dependency: not in core crates without approval.)

## 15. Server core: `decide`/`apply` + spec + teeth

```rust
pub fn decide(s: &State, env: &Envelope) -> Result<Vec<Event>, DecideError>;   // pure, total
pub fn apply(s: State, e: &Event) -> State;                                    // pure, total
pub fn query(s: &State, q: &QueryEnvelope) -> Result<View, QueryError>;         // pure, total, reads

pub type Decide = fn(&State, &Envelope) -> Outcome;
pub fn check_step(decide: Decide, before: &State, env: &Envelope) -> Result<(), &'static str>;
pub type Ask = fn(&State, &QueryEnvelope) -> Answer;
pub fn check_query(ask: Ask, s: &State, q: &QueryEnvelope) -> Result<(), &'static str>;
```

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

Add explicit boundary tests for values the small world never reaches (`u32::MAX`, maximum lengths) and Kani harnesses for whole value ranges. Kani proves value-level lemmas (the counter arithmetic, extracted into its own function), not whole steps over the state: see "Kani in practice" in `tooling.md`.

## 16. App core: `update`/`view`, effects as data

```rust
pub fn update(m: Model, e: &Event) -> (Model, Vec<Effect>);   // pure, total
pub fn view(m: &Model) -> ViewModel;                          // pure

pub enum Effect { Http { id: RequestId, call: ApiCall } }     // the shell executes it …
pub enum Event  { …, HttpDone { id: RequestId, result: ApiResult } }   // … and reports back
```

- Pending requests are tracked by `RequestId`; a response nobody waits for is ignored.
- `ApiCall::CreateTodo { title: Title, .. }` – a create cannot carry an invalid title (trybuild case).
- `ViewModel::can_submit` is a spec property: "the button is enabled exactly when pressing it does something".
- The shell supplies randomness (idempotency keys) and time as event data.

App spec examples: no double submit, creates what the user typed, stale responses ignored, every effect tracked, loaded data never thrown away, a failed first load stops the spinner.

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

Complete mediation has its own cases (pattern 19): `forge_event` (every `Event` variant), `forge_state` (mutate), `read_state` (fields and getters), `forge_view`.

**Rule:** `trybuild`, not ```` ```compile_fail ```` doctests: doctests accept any error (codes are not checked on stable).

## 18. Finding spec gaps with mutation testing

`cargo mutants --package <core>` changes the code (e.g. `==` → `!=`, deletes `!`, returns defaults) and reruns the tests. A surviving mutant outside `spec.rs` means the spec or the tests cannot tell the difference: add a property or a boundary test. In the template this found 12 gaps in the app core (completion progress, spinner behaviour, data loss on failed refresh) before they were closed.

## 19. Complete mediation – every read and write goes through the core

**When:** Always. Every access to every object is checked for authority, every time, and there is no path around the check (Saltzer and Schroeder, 1975). In zdack the check lives in the core, because only the core is proven. That includes reads: a list endpoint that runs `SELECT … WHERE owner = $1` in the handler has its permission check in unproven code.

**Writes: no bypass.** The shell holds a `State` but cannot touch it, and cannot make an event:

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

pub enum Event {
    #[non_exhaustive]                               // shells match with `..`, never construct
    Deleted { id: TodoId, by: UserId },
    // … every variant, including new ones
}
```

`#[non_exhaustive]` goes on each **variant**, not on the enum: on the enum it would force a `_` arm in every shell `match`, which the lints forbid. The only events that exist are the ones `decide` made from a capability or a witness, and `State` changes only by applying them.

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
pub fn query(s: &State, q: &QueryEnvelope) -> Result<View, QueryError> {    // in memory
    answer(q, &load(s, needs(q)))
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
- trybuild: `forge_event` (no variant can be constructed outside the core), `forge_state` (no field can be assigned), `read_state` (no field, no getter), `forge_view`, plus `forge_authenticated`.
- Kani, as value-level lemmas over one todo or two rows (not over the `BTreeMap` state, see `tooling.md`): `only_the_owner_can_mutate_a_todo` over `owns`, `a_guest_can_only_log` over `decide_guest`, `a_view_never_contains_a_foreign_todo` over `visible` and `answer`.
- An integration test (it links the crate as a shell does) shows that `format!("{state:?}")` is `State { .. }`.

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

**Rule:** No handler reads or changes state, storage or the event log except through a core function. Each new `Event` variant is `#[non_exhaustive]`; each new view type is `#[non_exhaustive]` and built from a witness; each new query has its visibility P and F property and a broken implementation in the teeth test. With a database, the shell runs what `needs` asks for and passes every row to `answer` (see `operations.md`, section 11).

What this does not cover: the shell still owns storage. It can drop a `State` and start again from `State::default()`, apply the same decided events twice or to another state, or read its own event log. Binding decided events to the state they were decided on is part of the commit design, not of this pattern.
