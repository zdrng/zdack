# Operations: logging, replay, audit, transactions

The core is deterministic: the same state and the same envelope give the same result, on every machine, forever. Everything in this file follows from that.

## 1. The determinism contract

- The core never reads a clock, a random source, the environment or the network. It cannot, because it is `no_std`, and `verify.sh` checks the compiled core too: linked into one WebAssembly module, it must import nothing (`tooling.md`, "The core imports nothing").
- Anything like that is an input. The shell reads the clock and puts the time into the `Envelope`. IDs from outside, random tokens and feature flags go in the same way.
- `no_std` does not mean no collections. The core uses `alloc`: `Vec`, `String`, `Box`, `BTreeMap`, `BTreeSet`. The shell binary supplies the allocator. Use `BTreeMap`, never `HashMap`. `HashMap` needs OS randomness, and its iteration order differs between runs.

## 2. The core does not log

- No `log` or `tracing` in the core, even though the `log` facade would compile under `no_std`. A log call is a hidden output: it is not in the signature, and the spec cannot see it.
- What you would log is already data. On the server, that is the events or the `DecideError` that `decide` returns. In the app, it is the effects that `update` returns.
- If a log line is genuinely needed in the app, it is an effect (`Effect::Log(LogLine)`). The core decides **what** to log, the shell decides **how** and **where**.
- Because logs are data, the spec can check them, for example "a `Secret` never appears in an event or a log effect".

## 3. One structured log line per request

The shell writes exactly one line per request, as JSON, on its own stream (stdout in the template; diagnostics go to stderr). A line that reached the core is a **replayable input**: what the core received and what it answered, as data. Do not write "saving…" and "saved…" prose pairs.

```json
{"git_sha":"3f9c2ab","logged_at_ms":1796824613088,"record":"command",
 "input":{"actor":2,"key":"0000…0003","command":{"cmd":"complete","id":0}},
 "outcome":{"refused":"not_found"}}
{"git_sha":"3f9c2ab","logged_at_ms":1796824613089,"record":"command",
 "input":{"actor":1,"key":"0000…0001","command":{"cmd":"create","title":"Buy milk"}},
 "outcome":{"retry":[{"event":"created","id":0,"owner":1,"title":"Buy milk"}]}}
{"git_sha":"3f9c2ab","logged_at_ms":1796824613090,"record":"query",
 "input":{"actor":1,"query":{"query":"my_todos"}},"outcome":{"todos":[0,2]}}
{"git_sha":"3f9c2ab","logged_at_ms":1796824613091,"record":"refused",
 "route":"POST /todos","actor":null,"reason":"missing_key"}
```

- `input` is the `Envelope` **after** parsing, written down by a shell-side DTO (the core has no serde): the actor as `authenticate` resolved it (never the token), the idempotency key, the parsed command or query, and every outside value the envelope carries (a time, an external ID) once it has them. A `Debug` string is not an input: nothing parses it back.
- `outcome` is the result as data: the `events` of a request carried out, `retry` with what the request it repeats was told (section 9), `refused` with the core's reason, or `not_persisted` (its journal entry could not be written, so nothing changed and the client got 503; written after the fact, while the log still works).
- **A command's line is part of its record.** The core hands the shell one `Record` per decided request (key, claim, outcome; `Record::entry()` is its journal entry if it is carried out) and applies and answers only once the shell wrote it (section 9). So the line is written **before** the request counts, never after: a request whose line cannot be written did not happen.
- **Round trip by construction.** The DTO is the parsed value written down, and reading it back runs the **same** parsers the HTTP border runs (one `command`, one key parser, one guest rule, in `wire.rs` of the template), never a second, looser one. So replay cannot accept an input the border would refuse. Tested: every input written down and read back is the same key and claim (property test), and random sessions replay line by line.
- **Reads** are logged too, one line each, with the reader and the query, and the answer as the IDs it contains, never the titles: a read changes nothing, but incident analysis needs to know what someone was shown, and replay checks it.
- **Refused at the border** (bad JSON, a bad path, an invalid title, no or a malformed idempotency key, a guest asking for something only users may do): a separate line kind, `"record":"refused"`, with the route, the resolved actor and the reason. Never the refused value: it is untrusted and may be personal data. It never reached the core; there is nothing to replay.
- **The log order is the commit order.** The line is written while the store's lock is held, inside the commit (`Tx::commit` runs the shell's `record` before it applies), by the store whose fields are private to its module: no handler can commit without its line, or write its line after another commit. F7 in the spec shows why: a store that writes the line after unlocking is caught by the model checker (two racing creates log their IDs the other way round). With a database, write the line inside the transaction, or record the commit sequence number in it and sort by that.
- **Personal data.** Secrets cannot be in the line: the input is built from the `Envelope`, which holds the resolved user, not the token; untrusted values are parsed before they are written down. What it does hold: user IDs, todo IDs, titles (in a create's input and in its `created` event) and free-text log messages. Treat the log as personal data (access, retention), pseudonymize user IDs and titles before it leaves the operators' store, and never show it to users (section 13).
- **No response without its line.** A command whose line cannot be written is not carried out: its journal entry is taken back, nothing is applied, the client gets 503 and retries with the same key, which is decided afresh because nothing happened. A read whose line cannot be written is not answered either (503): the rule is one line per request, a read of personal data is what an audit asks about, and a read is safe to send again, so withholding costs a retry and nothing else. A border refusal is answered only once its line is written, too. Every such failure is reported on stderr; alert on it.

```rust
impl Store {                                         // `Mutex<Store>`, fields private to this module
    fn execute(&mut self, envelope: &Envelope) -> Result<Outcome, Unrecorded> {
        let (journal, log) = (&mut self.journal, &mut self.log);
        self.ledger.transact(|tx| {                   // one transaction, see section 9
            let decision = tx.decide(envelope);
            // record first (entry, then line; a failed line takes the entry back), then apply
            tx.commit(decision, |record| write_ahead(journal, log, record))
        })
    }
    fn ask(&mut self, q: &QueryEnvelope) -> io::Result<Result<View, QueryError>> {
        let log = &mut self.log;
        self.ledger.query(q, |answer| log.write(&line(Logged::Query { … })))  // answered once logged
    }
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
- Every request-log line carries it, so a log that spans a deploy names the core of each line. Emit diagnostics as JSON too (`tracing-subscriber` with the json feature, on another stream than the request log), with the sha on the startup line, so log platforms such as CloudWatch can filter by field.

## 5. Events are the audit log

- Events are facts in the past tense (`Added`, `Completed`, `Deleted`, `KeyUsed`). They are stored append-only, in the same transaction as the tables they update.
- The unit of the log is the **journal entry** the core makes for each request it carries out: `Entry { key, claim, events }` — the idempotency key, the request as a claim (`Claim::User(UserId, UserCmd)`, the user without the proof of login), and the events as plain `EventKind` data. The last event records the key with the request it was used for and what that request was told (`KeyUsed { key, claim, told }`; in the template's journal `{"event":"key_used","key":"…","claim":{"by":"user","user":1,"command":{…}},"told":[{"event":"created","id":0,…}]}`), so a restored ledger tells a retry from a reused key and answers a retry, even one sent after a restart, with the original outcome. Rejected requests and retries change nothing and are not journaled.
- **Write-ahead.** A `Decision` is only data. `Tx::commit` hands the request's `Record` (its log line's content and, via `Record::entry()`, its journal entry) to the shell's `record` **before** it applies anything, and returns the outcome only when that succeeded. The shell writes the entry first (synced), then the log line; a log line that fails takes the entry back (the file is cut to where it was). If recording fails, nothing changed, nothing is answered, and the client retries with the same key. If the entry cannot be taken back either, the journal holds a request the ledger did not apply: the store fences itself (every later write 503) until a restart restores the ledger from the journal; the request then counts, and the client's retry is told its original outcome.
- The event table answers "who did what, when" completely and in typed form, without extra audit code.
- Current-state tables (`todos`) are projections of the events and can be rebuilt from them.

**Restoring.** A shell cannot make an `Event` (pattern 19), so it cannot load events into a state itself. It reads its entries back (parsing every value through the domain's parsers, as with any outside input) and calls `Ledger::restore(entries)`. Restore decides every entry's claim again, on the state restored so far, and accepts it only if the core decides exactly the stored events; otherwise it names the first entry that diverges (`Rejected`, `Retry` or `OtherEvents`) and the shell refuses to start. Restore is not a second set of rules next to `decide`: it **is** `decide`, so a restored ledger is always a state the core can reach, and a new event or command needs no extra restore code in the core.

**The trust boundary, honestly.**
- **Guaranteed by types:** a shell cannot turn stored data into an `Event` or a `State` except through `restore`.
- **Exhaustively checked (bounded):** restore accepts only entries that are steps the spec allows for the request they claim, and applies exactly what they store (P11, every real and forged entry of the small world); the journal of every commit restores to the state (F6, in every interleaving of two clients).
- **Not proven, the storage's job:** that a claim is authentic. Whoever can write the journal can claim that alice deleted her todo, and restore will accept it if alice could have. Protect the journal like the database it is: append-only access, no shell code path that writes entries other than the commit's `record`, and, if the threat model needs it, a MAC or signature per entry checked before `restore`.
- **Exhaustively checked (bounded):** a request whose record fails is neither applied nor answered and leaves state and journal exactly as before (P13, U7, with every commit's record written, failing at the journal or failing at the log line); F6 and F7 hold through it.
- **Tested:** the journal format (the shell's DTOs), that the write is durable (`sync_data`, a database commit), that a torn last line stops the start, that a failed append and a failed log line leave the file as it was, and that a journal that cannot be cut back fences the store.

## 6. Replay

A production log is enough to reproduce what happened. Provide replay as a shell command (`server-shell replay <log>` in the template), not in the core:

1. **The build.** Check every line's `git_sha` against the binary. A line of another build is refused with the advice to `git checkout <sha>`, build with `GIT_SHA=<sha>` and replay with that binary: only the same core decides the same way.
2. **The state.** Start from the empty ledger for a log that begins with the service's first request, or from the journal (`--from <journal>`, restored as at startup) for a log that begins where that journal ended: a rotated log, with a copy of the journal taken when it began (the journal is append-only, so its first N lines are the state at that moment).
3. **Rerun every line in order through the core**, on the same commit path as production: `Ledger::rerun(self) -> Rerun` gives the ledger up by value, and `Rerun::command(key, &claim, record)` runs `transact`, `decide` and `commit`; `record` fails for a line logged as `not_persisted`, as it did, so nothing changes. A logged retry reruns as a retry and must be told the same original outcome. A read reruns through `Rerun::query`. A border refusal is counted; it holds nothing to replay. Every input is read back through the border's parsers (section 3).
4. **Compare** each rerun outcome, written down as the log writes it, with the logged one. Stop at the first difference and report the line number, the logged outcome and the replayed outcome; exit non-zero.

Why this is sound, and how far:
- **Exhaustively checked (bounded):** F7 `log_replays`: in every interleaving of two clients, with every record written or failing, the log the store writes reruns to every logged outcome and to the current state. F7 holds only if the log order is the commit order and the claim holds everything `decide` depends on. The model of the template's store (the line written in the commit, before the events are applied) passes; a store that logs after unlocking, and a rerun that does not use the logged key, are caught. That the real shell behaves like that model is tested (the log of racing threads replays).
- **Guaranteed by types:** a `Rerun` never becomes a `Ledger` again (trybuild `rerun_serves`), so a claimed user, taken from a log, changes only a ledger that no longer serves requests. Like a journal, the log is trusted for who asked; replay shows what the core decides for those claims.
- **Symbolically proven:** the claim a line records (`Claim::of`) names exactly the requester and the command (the Kani harness of the journal claim).
- **Tested:** the DTO round trip, the shell's replay of recorded and random sessions and of N racing threads, a tampered outcome reported at its line, a line of another build refused.

For long histories, keep periodic snapshots of the state (tagged with the sha) and replay from the newest one. A snapshot is a shortcut past `restore`'s checks: load one only from storage you trust as much as the journal, through a core function, never by building a `State` in the shell.

## 7. From incident to test

`/zdack:incident` walks through this section: finding the line, the build that wrote it, neutral values instead of personal data, a shrunk history, and the verdict.

`server-shell replay <log> --emit-test <line>` replays the log up to that line (every earlier line must replay as logged) and prints a core test for it: the state the accepted requests before it built, the line's request or read, the spec's judgement of the step, and the outcome the log records. Paste it into `server-core/src/incident.rs`, which has the helpers, and rename it after what happened:

```rust
#[test]
fn incident_2026_12_09_bob_cannot_complete_alices_todo() {      // from `--emit-test 3`
    let before = state_after(&[(
        key("00000000000000000000000000000001"),
        Claim::User(user(1), UserCmd::Create { title: title("Buy milk") }),
    )]);
    let request = envelope(
        key("00000000000000000000000000000002"),
        &Claim::User(user(2), UserCmd::Complete { id: todo(0) }),
    );
    spec::check_step(decide, &before, &request).expect("the step obeys the spec");
    assert_eq!(
        kinds(&decide(&before, &request)),
        Err(DecideError::NotFound),
        "the outcome the log records"
    );
}
```

- **Red:** the code violates the spec. Fix the code.
- **Green, but the production result was wrong anyway:** the spec is missing a property. The incident is the first example for `/zdack:spec`.
- **Green and right:** not a bug. The test documents why, for example "P3 requires this refusal".

The emitted tests compile: the template's `incident.rs` ends with what `--emit-test` prints for a recorded session, and a shell test checks that it still prints exactly that. The values are rendered from the parsed input, keys and titles through the same parsers (`key("…")`, `title("…")`).

## 8. Facts, not the whole world

- The in-memory `State` of the template is the model of the world. It is right for model checking, for replay and for small services.
- With a database, `decide` takes only the slice it needs. The core defines the shape of that slice, and the shell fills it with targeted queries:

```rust
pub struct Facts {
    pub key_used_for: Option<KeyUse>,  // the request this requester's key was used for, and what it was told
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
impl Store {                          // shell: `Mutex<Store { ledger, journal, log }>`
    fn execute(&mut self, envelope: &Envelope) -> Result<Outcome, Unrecorded> {
        let (journal, log) = (&mut self.journal, &mut self.log);
        self.ledger.transact(|tx| {
            let decision = tx.decide(envelope);              // `decide` sees `&State`, read-only
            tx.commit(decision, |record| write_ahead(journal, log, record))
        })                                // record first, then apply, then answer; consumes both
    }
}
// the Mutex is how the shell gets the `&mut Ledger` that `transact` needs
let outcome = app.store.lock()?.execute(&envelope);
```

**The write-ahead order: decide → record → apply → answer.** After `decide` nothing has happened yet: a `Decision` is data, and its outcome is private (trybuild `unrecorded_answer`). `commit` hands the `Record` to `record`, applies only on `Ok`, and returns the outcome only then, so the answer comes from the committed result and a shell cannot apply or answer a request whose record failed (**guaranteed by types**). The record has two parts with two jobs, kept apart: the journal (durable truth, synced, kept forever, restored at startup) and the log line (every request, for operators and replay, with its own retention and its own sink). One durable record for both would force the log's retention and personal-data rules onto the journal, or the journal's sync on every read. So both are written before the request counts, in the order that can be undone: the journal entry (it can be cut back), then the log line (it cannot; once it is written, the request has happened). P13 and U7 in the spec, model-checked with records that fail at either write, catch a store that applies before recording, one that answers after a failed record, and one that leaves the entry of a failed record in the journal. With a database, write the event rows and the log row in the database transaction and commit it before answering; the commit is the record.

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

**Idempotency: a retry gets the original outcome.** A key exists so that a request whose answer was lost (a timeout, a 503, a dropped connection) can be sent again safely. A retry, the same request of the same requester with the same key, is told exactly what the first one was told, whatever happened since: a create's retry the same ID, a retried complete of a todo deleted since its original success (F9). That is why the key's record holds what its request was told (`KeyUsed { key, claim, told }`): the core repeats it, it never decides the retry again on today's state (that would tell the client its earlier request failed, which is false). A new request with a new key is decided on today's state as usual. Another request with a used key is refused (`KeyReused`, 422).

**Key expiry (a pattern, not the template's behaviour).** In the template a used key stays used forever, so a late retry can never run twice (an `INTENDED` note in `spec.rs`). Production systems usually expire keys after a fixed window (for example 24 hours) so the key table stays bounded. Make that a named rule in the spec, not a cleanup job: the time enters through the `Envelope` (section 1), the key record stores when it was used, `decide` treats a key older than the window as unused, and the spec says so in plain words (a request with an expired key is decided afresh; within the window a retry gets the original outcome). Prune expired records only through the core, as events.

Flows with several steps:

- **Prefer one command.** If "create a list and add three todos" must happen all or nothing, model it as one `Command`. One `decide` returns all events, so atomicity is part of the core and its spec, not something the shell has to remember.
- If several `decide` calls must share one transaction, feed the events of each step into the facts of the next, either in memory or by re-reading inside the same transaction.

## 10. External systems

No transaction spans a payment provider, an email service or another API. What such a program really does is an assumption until it was tested: `outside.md`.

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
- Reads are logged like writes (one line: the reader, the parsed query, and the answer as the IDs it contains), but without the view's content: titles are personal data, and replay does not need them. Replay reruns the read and compares the IDs (section 6).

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
- **Log lines.** The request log (section 3) holds the input and the outcome of every user's requests and reads, and the IDs every read answered with. It is for operators, never shown to users; access to it is an operational decision. The core never logs, so no log line is part of what the spec says a user is told; a replay tool reads the log, it does not answer users.
- **Rate limits, quotas, queues.** A limit shared between users (one global rate limit, one queue) lets one user see another's activity. Shared limits are a flow: declare them as a `D…` in the spec if they are part of the product, or make them per user.
- **Identifiers in URLs and responses.** IDs are what the core issued. The template numbers todos in one sequence for everyone, which tells a creator how many todos were created before theirs (declared as D1). Removing that flow (IDs per user, or random IDs supplied by the shell like idempotency keys) is a spec change.
