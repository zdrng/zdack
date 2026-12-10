# Operations: logging, replay, audit, transactions

The core is deterministic: the same state and the same envelope give the same result, on every machine, forever. Everything in this file follows from that.

## 1. The determinism contract

- The core never reads a clock, a random source, the environment or the network. It cannot, because it is `no_std`.
- Anything like that is an input. The shell reads the clock and puts the time into the `Envelope`. IDs from outside, random tokens and feature flags go in the same way.
- `no_std` does not mean no collections. The core uses `alloc`: `Vec`, `String`, `Box`, `BTreeMap`, `BTreeSet`. The shell binary supplies the allocator. Use `BTreeMap`, never `HashMap`. `HashMap` needs OS randomness, and its iteration order differs between runs.

## 2. The core does not log

- No `log` or `tracing` in the core, even though the `log` facade would compile under `no_std`. A log call is a hidden output: it is not in the signature, and the spec cannot see it.
- What you would log is already data. On the server, that is the events or the `DecideError` that `decide` returns. In the app, it is the effects that `update` returns.
- If a log line is genuinely needed in the app, it is an effect (`Effect::Log(LogLine)`). The core decides **what** to log, the shell decides **how** and **where**.
- Because logs are data, the spec can check them, for example "a `Secret` never appears in an event or a log effect".

## 3. One structured log line per request

The shell writes exactly one line per request that reached the core. Do not write "saving…" and "saved…" prose pairs:

```json
{"git_sha":"3f9c2ab",
 "input":{"actor":2,"key":"c3","now":1796824613088,"command":{"type":"complete","id":0}},
 "outcome":"Err(NotOwner)"}
```

- `input` is the `Envelope` **after** parsing: exactly what the core received. It is serialized by a shell-side DTO, because the core has no serde.
- `outcome` is the result: the events or the error.
- A request rejected at the border (bad JSON, invalid title) never reached the core. Log the raw request separately; there is nothing to replay.
- Secrets: `Secret<T>` and `Untrusted<T>` have redacting `Debug` impls, so `?envelope` is safe to log. Pseudonymize personal data, or keep it in a separate store with short retention.

```rust
fn run(app: &App, envelope: Envelope) -> Response {
    let mut store = app.store.lock()?;
    let outcome = store.execute(&envelope);                // one transaction, see section 9
    // while the lock is held, so the log order is the commit order
    tracing::info!(git_sha = GIT_SHA, input = ?envelope, outcome = ?outcome, "request");
    // …
}
```

## 4. The git sha

Shell and core are compiled together, so the sha of the binary identifies the exact core.

```rust
const GIT_SHA: &str = match option_env!("GIT_SHA") {
    Some(sha) => sha,
    None => "dev",
};
```

- CI sets it: `GIT_SHA=$(git rev-parse --short HEAD) cargo build --release`. Do not use a `build.rs` that calls `git`, because Docker build contexts usually have no `.git`.
- Use the same sha as the container image tag.
- Set it once on a root span (`tracing::info_span!("app", git_sha = GIT_SHA)`), not in every log call. Emit JSON (`tracing-subscriber` with the json feature) so log platforms such as CloudWatch can filter by field.

## 5. Events are the audit log

- Events are facts in the past tense (`Added`, `Completed`, `Deleted`, `KeyUsed`). They are stored append-only, in the same transaction as the tables they update.
- The unit of the log is the **journal entry** the core makes for each accepted request: `Entry { key, claim, events }` — the idempotency key, the request as a claim (`Claim::User(UserId, UserCmd)`, the user without the proof of login), and the events as plain `EventKind` data. `Tx::commit` hands it to the shell's `persist` **before** it applies the events (write-ahead): if writing fails, nothing changed and the client may retry with the same key. Rejected requests and retries change nothing and are not journaled.
- The event table answers "who did what, when" completely and in typed form, without extra audit code.
- Current-state tables (`todos`) are projections of the events and can be rebuilt from them.

**Restoring.** A shell cannot make an `Event` (pattern 19), so it cannot load events into a state itself. It reads its entries back (parsing every value through the domain's parsers, as with any outside input) and calls `Ledger::restore(entries)`. Restore decides every entry's claim again, on the state restored so far, and accepts it only if the core decides exactly the stored events; otherwise it names the first entry that diverges (`Rejected`, `Retry` or `OtherEvents`) and the shell refuses to start. Restore is not a second set of rules next to `decide`: it **is** `decide`, so a restored ledger is always a state the core can reach, and a new event or command needs no extra restore code in the core.

**The trust boundary, honestly.**
- **Guaranteed by types:** a shell cannot turn stored data into an `Event` or a `State` except through `restore`.
- **Exhaustively checked (bounded):** restore accepts only entries that are steps the spec allows for the request they claim, and applies exactly what they store (P11, every real and forged entry of the small world); the journal of every commit restores to the state (F6, in every interleaving of two clients).
- **Not proven, the storage's job:** that a claim is authentic. Whoever can write the journal can claim that alice deleted her todo, and restore will accept it if alice could have. Protect the journal like the database it is: append-only access, no shell code path that writes entries other than `persist`, and, if the threat model needs it, a MAC or signature per entry checked before `restore`.
- **Tested:** the journal format (the shell's DTOs), that the write is durable (`sync_data`, a database commit) and that a torn last line stops the start.

## 6. Replay

A production log is enough to reproduce what happened:

1. Check that the log's `git_sha` matches the binary. If it does not, `git checkout <sha>` first.
2. Rebuild the state: `Ledger::restore` on the stored journal, or feed every logged input through `decide` in order (rejected inputs produce no events).
3. For every line, run `spec::check_step(&state, &envelope)` and compare the result with the logged `outcome`.
4. Stop at the first difference and report the line, the logged outcome and the replayed outcome.

For long histories, keep periodic snapshots of the state (tagged with the sha) and replay from the newest one. A snapshot is a shortcut past `restore`'s checks: load one only from storage you trust as much as the journal, through a core function, never by building a `State` in the shell. Provide replay as a shell command (`server-shell replay <log>`), not in the core.

## 7. From incident to test

Copy the inputs from the log into a test in the core crate:

```rust
#[test]
fn incident_2026_12_09_user_2_cannot_complete_todo_0() {
    let state = apply_all(State::default(), &events_from_log);
    let failing = envelope_from_log;
    spec::check_step(&state, &failing).expect("the step obeys the spec");
    assert_eq!(decide(&state, &failing), Err(DecideError::NotOwner));
}
```

- **Red:** the code violates the spec. Fix the code.
- **Green, but the production result was wrong anyway:** the spec is missing a property. The incident is the first example for `/zdack:spec`.
- **Green and right:** not a bug. The test documents why, for example "P3 requires this refusal".

## 8. Facts, not the whole world

- The in-memory `State` of the template is the model of the world. It is right for model checking, for replay and for small services.
- With a database, `decide` takes only the slice it needs. The core defines the shape of that slice, and the shell fills it with targeted queries:

```rust
pub struct Facts {
    pub key_used: bool,
    pub todo: Option<TodoFacts>,    // only the todo the command is about
    pub open_todos_of_actor: u32,   // only if a rule needs it
}

pub(crate) fn decide(facts: &Facts, env: &Envelope) -> Outcome   // shells reach it via Tx::decide
```

- Optionally the core also decides what to load for a command: `fn facts_needed(cmd: &Command) -> FactsQuery`. The shell runs that query inside the transaction, then calls `tx.decide`. Reads work the same way and always do (section 11).
- The model checker can still explore the full `State`: derive `Facts` from `State` in the spec crate, and check that both paths agree.
- The shell never reads the facts for a decision of its own. It loads them, hands them over, and writes what `decide` returned; `Event` cannot be constructed outside the core (pattern 19 in `patterns.md`).
- Facts are loaded only through a transaction, and the decision made on them is bound to it (section 9, pattern 20).

## 9. Transactions

Every request runs **load facts → decide → write events and projections** as one atomic unit, even when `decide` is called only once. Otherwise the facts can go stale between the read and the write: two creates get the same ID (a lost update), a request and its retry both run (a key used twice), a complete lands on a todo deleted in between.

In the core this is a type, not a convention (pattern 20 in `patterns.md`). In memory:

```rust
impl Store {                          // shell: `Mutex<Store { ledger, journal }>`
    fn execute(&mut self, envelope: &Envelope) -> io::Result<Outcome> {
        let journal = &mut self.journal;
        self.ledger.transact(|tx| {
            let decision = tx.decide(envelope);              // `decide` sees `&State`, read-only
            tx.commit(decision, |entry| journal.append(entry)) // persist first, then apply; consumes both
        })
    }
}
// the Mutex is how the shell gets the `&mut Ledger` that `transact` needs
let outcome = app.store.lock()?.execute(&envelope);
```

- `Ledger::transact` needs `&mut Ledger`: shared between requests, the ledger must sit behind a lock or one owner task.
- `Decision<'tx>` is branded with its transaction (an invariant lifetime, a fresh one per `transact`): it cannot leave the closure, cannot be committed later, and cannot be committed by another transaction (trybuild cases). `commit(self, …)` consumes the transaction.
- `decide` never gets `&mut`; state changes only by `apply(State, &Event) -> State`, called only by `commit`.

With a database the shape is the same; the core owns the transaction type and the shell implements storage under it:

```rust
// core
pub trait Storage {                                  // implemented by the shell over a DB transaction
    type Error;
    fn load(&mut self, what: &FactsQuery) -> Result<FactRows, Self::Error>;   // rows are claims (section 11)
    fn append(&mut self, entry: &Entry) -> Result<(), Self::Error>;          // events + projections + outbox
    fn commit(self) -> Result<(), Self::Error>;
}
pub fn transact<S: Storage, R>(storage: S, work: impl for<'tx> FnOnce(Tx<'tx, S>) -> R) -> R;
impl<'tx, S: Storage> Tx<'tx, S> {
    pub fn facts(&mut self, env: &Envelope) -> Result<Facts<'tx>, S::Error>; // only through `tx`
    pub fn decide(&self, facts: &Facts<'tx>, env: &Envelope) -> Decision<'tx>;
    pub fn commit(self, d: Decision<'tx>) -> Result<Outcome, S::Error>;    // append, then commit
}
```

- Facts exist only as `Facts<'tx>` from the transaction, a decision only as `Decision<'tx>` on them, and only that transaction writes it: **guaranteed by types**, as in memory. (With an async driver the trait methods are `async fn`; the brand works the same.)
- **Outside the proof, tested:** whether the database really isolates the transaction. Pick one and test it with concurrent requests against a real database:
  - Pessimistic: `SELECT … FOR UPDATE` on the rows the decision depends on, or `SERIALIZABLE` with retry on serialization failures.
  - Optimistic: `UPDATE … WHERE id = $1 AND version = $2`. If no row matched, reload the facts and decide again.
- Back these with database constraints: a `UNIQUE` index on the requester and the idempotency key, `(actor, key)` (a second commit of the same key by the same requester fails instead of running twice; another requester's key is another key, so one user can neither block nor detect another's request), and foreign keys.
- The model checker's concurrency test shows what each of these must prevent: a store that decides on a snapshot and commits onto a changed state is caught by P4, P8 and P3.

Flows with several steps:

- **Prefer one command.** If "create a list and add three todos" must happen all or nothing, model it as one `Command`. One `decide` returns all events, so atomicity is part of the core and its spec, not something the shell has to remember.
- If several `decide` calls must share one transaction, feed the events of each step into the facts of the next, either in memory or by re-reading inside the same transaction.

## 10. External systems

No transaction spans a payment provider, an email service or another API.

- Model the flow as a state machine in the core (`PaymentRequested` → `PaymentConfirmed` / `PaymentFailed`). Its order is then in the spec, for example "never `Paid` before `PaymentConfirmed`".
- The shell writes the events **and** an outbox entry in the same transaction.
- A worker sends the outbox entries with the idempotency key, so retries are harmless.
- The provider's answer comes back as a new `Envelope`.

## 11. Reads go through the core

Every read goes through the core, like every write: the core is the part that is proven, so the check "may this reader see this?" lives there and nowhere else (complete mediation, pattern 19 in `patterns.md`). A read changes nothing and produces no events, but it needs authority just as a write does: the same capability (`Authenticated`), the same rule as data in the core (a `Sees` witness next to `Owns`), and the same answer for foreign and missing resources (`NotFound`).

In memory, the shell calls `ledger.query(&QueryEnvelope { reader, query })` and renders the `View`. It cannot read the `Ledger` or its `State` itself: their fields and getters are private and their `Debug` is redacted.

With a database, the core says what to load, the shell runs it, and the core checks every returned row again before it reaches the view:

```rust
pub enum Load { TodosOwnedBy(UserId), Todo(TodoId) }             // a query, as data
pub struct Row { pub id: TodoId, pub owner: UserId, pub title: Title, pub done: bool }

pub fn needs(q: &QueryEnvelope) -> Load;                          // core: what to fetch
pub fn answer(q: &QueryEnvelope, rows: &[Row]) -> Result<View, QueryError>; // core: every row checked
```

```rust
// shell
let q = QueryEnvelope { reader, query: Query::MyTodos };
let rows: Vec<Row> = match needs(&q) {             // the shell's DB code parses columns into a Row
    Load::TodosOwnedBy(user) => db.todos_where_owner(user).await?,  // SELECT … WHERE owner = $1
    Load::Todo(id) => db.todo_by_id(id).await?,                     // SELECT … WHERE id = $1
};
let view = answer(&q, &rows);                      // the permission check
```

- The `WHERE` clause is a load hint for efficiency, not the permission check. The check is `answer`: a row the reader may not see never reaches the view, whatever the SQL returned.
- `Load::Todo(id)` deliberately fetches the row whoever owns it; `answer` turns a foreign row into the same `NotFound` as a missing one.
- The template's in-memory `query` (behind `Ledger::query`) is exactly `answer(q, &load(state, needs(q)))`, so the model checker covers this path, and a test runs the whole model check with a loader that returns every row, to show that over-fetching cannot leak.

The boundary, honestly:
- **Over-fetching** (rows of other users, rows that were not asked for) is caught by the core: exhaustively checked (bounded) in the model checker, and the row check is symbolically proven by a Kani lemma.
- **Under-fetching** (a row the reader owns that the SQL missed, a stale replica, a wrong join) is not caught: the core cannot check rows it never receives. That stays **tested**: integration tests of the shell's SQL against a real database, comparing `answer(needs)` with the in-memory `query` on the same events.
- **The rows themselves** are trusted to be what is stored. A shell that invents a row with the reader as owner is a broken shell; the core cannot tell. Rows come from the event projections the core's events built (section 5).
- Reads are logged like writes (one line, the parsed `QueryEnvelope` and the outcome), but without the view's content: it is personal data, and replay does not need it, because a read changes nothing.

## 12. Witnesses and `decide`

- Per-operation functions that take a witness are good style: `fn complete(state: &State, todo: Owned<'_>, now: Timestamp)`. `Owned<'s>` has private fields, only `owned(state, actor, id)` creates one, and the lifetime ties it to one version of the state, so a stale proof cannot be used.
- Keep `decide` anyway, as a thin dispatcher over those functions. It gives one serializable input type for logging and replay. It keeps idempotency and authentication in one place, so a new operation cannot forget them. It gives one function for `check_step` and the model checker. And adding a `Command` variant forces handling it.
- Witnesses are never logged or stored. Log the command; on replay the witness is derived again.
- The same idea one level up: `Owns<'s>` binds a proof to the snapshot `decide` looked at; `Decision<'tx>` binds what `decide` returned to the transaction that commits it (section 9).

## 13. What a user observes outside the core

The `N…` properties in `spec.rs` (noninterference, pattern 22) prove, within the model checker's bounds, that what the core tells a user (the outcome of their request, the answer to their query) does not depend on other users' data beyond the declared `D…` flows. A user observes more than that. These channels are the shell's and stay **unproven**; keep them as independent of other users' data as the core's answer is:

- **Response content and status.** Render only what the core returned, and nothing else from the store. Foreign and missing get the same status, the same body, the same headers. A `404` with a different message, or a `403` for foreign items, undoes `NotFound`.
- **Response size.** A response's size follows from the core's answer if the shell renders only that. Padding or compressing a response that mixes in other data (a shared cache, a counter) can leak through its length.
- **Timing.** A lookup that is fast for a missing row and slow for a foreign one (a second query, a permission join, a cache) tells them apart. With a database, load the same way for both (`needs` fetches the row whoever owns it; `answer` refuses it), and do the same work after a refusal. Constant time is not claimed.
- **Log lines.** The per-request log line (section 3) holds the envelope and the outcome of every user. It is for operators, never shown to users; access to it is an operational decision. The core never logs, so no log line is part of what the spec says a user is told.
- **Rate limits, quotas, queues.** A limit shared between users (one global rate limit, one queue) lets one user see another's activity. Shared limits are a flow: declare them as a `D…` in the spec if they are part of the product, or make them per user.
- **Identifiers in URLs and responses.** IDs are what the core issued. The template numbers todos in one sequence for everyone, which tells a creator how many todos were created before theirs (declared as D1). Removing that flow (IDs per user, or random IDs supplied by the shell like idempotency keys) is a spec change.
