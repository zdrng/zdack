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
#[tracing::instrument(skip_all, fields(git_sha = GIT_SHA, key = %envelope.key))]
async fn handle(app: &App, envelope: Envelope) -> Response {
    // load facts, decide, write: see section 8
    match decide(&facts, &envelope) {
        Ok(events) => tracing::info!(input = ?envelope, events = ?events, "decided"),
        Err(error) => tracing::warn!(input = ?envelope, error = ?error, "rejected"),
    }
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

- Events are facts in the past tense (`Added`, `Completed`, `Deleted`, `KeyUsed`). Store them append-only, in the same transaction as the tables they update.
- The event table answers "who did what, when" completely and in typed form, without extra audit code.
- Current-state tables (`todos`) are projections of the events and can be rebuilt from them.

## 6. Replay

A production log is enough to reproduce what happened:

1. Check that the log's `git_sha` matches the binary. If it does not, `git checkout <sha>` first.
2. Rebuild the state: apply the stored events with `apply_all`, or feed every logged input through `decide` in order (rejected inputs produce no events).
3. For every line, run `spec::check_step(&state, &envelope)` and compare the result with the logged `outcome`.
4. Stop at the first difference and report the line, the logged outcome and the replayed outcome.

For long histories, keep periodic snapshots of the state (tagged with the sha) and replay from the newest one. Provide replay as a shell command (`server-shell replay <log>`), not in the core.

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

pub fn decide(facts: &Facts, env: &Envelope) -> Result<Vec<Event>, DecideError>
```

- Optionally the core also decides what to load: `fn needs(cmd: &Command) -> Query`. The shell runs that query, then calls `decide`.
- The model checker can still explore the full `State`: derive `Facts` from `State` in the spec crate, and check that both paths agree.

## 9. Transactions

Every request runs **load facts → decide → write events and projections** as one atomic unit, even when `decide` is called only once. Otherwise the facts can go stale between the read and the write.

- Pessimistic: `SELECT … FOR UPDATE` on the rows the decision depends on.
- Optimistic: `UPDATE … WHERE id = $1 AND version = $2`. If no row matched, reload the facts and decide again.
- Back these with database constraints: a `UNIQUE` index on the idempotency key, and foreign keys.

Flows with several steps:

- **Prefer one command.** If "create a list and add three todos" must happen all or nothing, model it as one `Command`. One `decide` returns all events, so atomicity is part of the core and its spec, not something the shell has to remember.
- If several `decide` calls must share one transaction, feed the events of each step into the facts of the next, either in memory or by re-reading inside the same transaction.

## 10. External systems

No transaction spans a payment provider, an email service or another API.

- Model the flow as a state machine in the core (`PaymentRequested` → `PaymentConfirmed` / `PaymentFailed`). Its order is then in the spec, for example "never `Paid` before `PaymentConfirmed`".
- The shell writes the events **and** an outbox entry in the same transaction.
- A worker sends the outbox entries with the idempotency key, so retries are harmless.
- The provider's answer comes back as a new `Envelope`.

## 11. Reads

- Queries change nothing and produce no events. They may go straight to the database (`SELECT … WHERE owner = $1`).
- Route reads through the core only when visibility follows rules worth proving, for example shared todos. Then the shell loads the rows and the core filters them.

## 12. Witnesses and `decide`

- Per-operation functions that take a witness are good style: `fn complete(state: &State, todo: Owned<'_>, now: Timestamp)`. `Owned<'s>` has private fields, only `owned(state, actor, id)` creates one, and the lifetime ties it to one version of the state, so a stale proof cannot be used.
- Keep `decide` anyway, as a thin dispatcher over those functions. It gives one serializable input type for logging and replay. It keeps idempotency and authentication in one place, so a new operation cannot forget them. It gives one function for `check_step` and the model checker. And adding a `Command` variant forces handling it.
- Witnesses are never logged or stored. Log the command; on replay the witness is derived again.
