# zdack project

Created from the zdack template. A todo app that shows every zdack pattern end to end; replace it feature by feature with `/zdack:spec` and `/zdack:feature`.

```
zdack.toml               zdack version, core crates + allowed dependencies (hooks activate here)
crates/
  domain/                Untrusted, Secret, typed IDs, Title, NonEmpty, Cents, IdempotencyKey
  server-core/           Ledger: transact/decide/commit (writes), query (reads), restore, rerun (replay); spec.rs (I1, P1–P13, F1–F10, U1–U7, N1–N2, D1, X1–X5), model checks (with vacuity and outcome coverage), teeth tests, Kani, incident.rs (log lines as tests), catalogue.rs (outcomes and open questions)
  app-core/              update/view, spec.rs (I1–I3, P1–P10, F1–F14, U1–U11, X1–X5), model check (with vacuity and outcome coverage), teeth test, catalogue.rs
  gate-core/             example of controlling a program outside: Observed/Requested, spec.rs (P1–P3, F1–F4, E1–E2), model check against a hostile program, teeth test
  gate-shell/            starts that program, sends commands, reads its reports
  gatekeeper/            the program outside (an example, not part of the product), and the attack on it (tests/attack.rs)
  server-shell/          axum HTTP shell (Idempotency-Key header, bearer tokens, a replayable JSON request log, JSON-lines journal, `replay`)
  bindings/              the bridge → Kotlin/Swift (UniFFI, default) and TypeScript (wasm-bindgen, feature `web`)
  bindgen/               uniffi-bindgen tool (build time only)
  testkit/               breadth-first model checker with shortest counterexamples, a two-run noninterference check, and surveys for vacuity and outcome coverage, and random attacks on a real program (attack)
  core-probe/            the core crates as one WebAssembly module that must import nothing (not shipped, never run)
apps/android/            Kotlin/Compose shell (renders Screen, executes effects)
apps/web/                TypeScript/React shell: the same app-core as WebAssembly, strict TypeScript, CSP, browser tests
scripts/verify.sh        Definition of Done
```

## Run

```bash
scripts/verify.sh              # format, lints, core purity, core imports nothing (WebAssembly), tests, web shell types and lints, docs, bridges, web build and browser tests, cargo-deny, Kani if installed
scripts/verify.sh --full       # + Kani mandatory + mutation testing
cargo test --release -p server-core catalogue -- --nocapture   # every outcome's shortest trace, and the open questions
cargo test --release -p app-core catalogue -- --nocapture      # the same for the app
cargo run -p server-shell      # http://127.0.0.1:3000, tokens: alice-token, bob-token
cargo run -p server-shell -- --journal todos.jsonl   # the same, persisted and restored on restart
cargo run -p server-shell > requests.jsonl           # the request log is stdout, diagnostics stderr
cargo run -p server-shell -- replay requests.jsonl   # rerun it through the core, stop at the first difference
cargo run -p server-shell -- replay requests.jsonl --emit-test 3   # line 3 as a core test
(cd apps/web && pnpm install && pnpm bridge && pnpm dev)            # the web shell on http://127.0.0.1:5173, with server-shell running
```

```bash
curl -X POST localhost:3000/todos -H 'Authorization: Bearer alice-token' \
  -H 'Idempotency-Key: 0123456789abcdef0123456789abcdef' \
  -H 'Content-Type: application/json' -d '{"title":"Buy milk"}'      # 201 {"id":0}
# same request again                                                   # 201 {"id":0}: the original answer
# same key, another title                                              # 422: the key was used for a different request
curl localhost:3000/todos -H 'Authorization: Bearer alice-token'       # 200 [{"id":0,"title":"Buy milk","done":false}]
curl localhost:3000/todos/0 -H 'Authorization: Bearer bob-token'       # 404: foreign and missing look the same
```

The API (every write needs an `Idempotency-Key` header; a guest may only log):

| Request | Success | Refused |
|---|---|---|
| `GET /todos` | 200, the reader's todos | 401 for a guest |
| `GET /todos/{id}` | 200, the todo | 404 missing or foreign (the same), 401 for a guest |
| `POST /todos` `{"title":…}` | 201 `{"id":…}`, a retry the same | 422 invalid title, 507 no ID left |
| `POST /todos/{id}/complete` | 204 (also when already done) | 404 missing, foreign or deleted |
| `POST /todos/{id}/reopen` | 204 (also when already open) | 404 missing, foreign or deleted |
| `DELETE /todos/{id}` | 204 | 404 missing, foreign or deleted |
| `POST /log` `{"message":…}` | 202 | |

Any request can also get 503: its record (its log line and, for a write that changes something, its journal entry) could not be written, so nothing happened. Send it again, a write with the same `Idempotency-Key`.

A retry (the same user, key and request) gets the original answer again, whatever happened since (a create's retry the same ID; a retried complete of a todo deleted since its original 204), and changes nothing. The same key with a different request is refused with 422 (the IETF HTTPAPI `Idempotency-Key` draft's status for a key reused with a different payload) and changes nothing. A key is the requester's own: another user's use of it is another key. A missing or malformed key is 400.

Every read and every write goes through `server-core` (complete mediation): the shell holds the core's `Ledger` in a `Mutex` and writes through `ledger.transact(|tx| { let d = tx.decide(&envelope); tx.commit(d, record) })`, reads through `ledger.query(&q, record)`. Nothing counts before it is recorded: `commit` hands the request's record to the shell first (the journal entry, then the log line) and applies and answers only when that succeeded; a read is answered only once its line is written. It cannot read or change the state, construct or apply an `Event`, or commit a decision made in another transaction; `tests/ui` in `server-core` proves it, and the model checker runs two concurrent requests in every interleaving. With `--journal`, every request carried out is appended as one JSON line before it is applied (and taken back if its log line then fails), and at startup `Ledger::restore` decides every line again; a line the core would not decide the same way stops the start. The one unproven step of authority is `authenticate` in the shell, where a bearer token becomes a user; the journal is trusted for who asked. What one user is told never depends on another user's data (N1, N2), except for one declared flow: todo IDs are one sequence for everyone, so a new todo's ID tells its creator how many todos were created before it (D1). Idempotency keys belong to their requester.

Every request is logged as one JSON line on stdout (diagnostics go to stderr), written under the store's lock, so the log order is the commit order. A line that reached the core holds `git_sha`, the `input` as the core received it (the user `authenticate` resolved, never the token; the key; the parsed command or query) and the `outcome` as data (the events, a retry's original outcome, or the refusal; for a read only the IDs it answered with, never the titles). A request refused at the border gets a `"record":"refused"` line with the route and the reason, and nothing to replay. The log holds user IDs, titles and log messages: treat it as personal data and pseudonymize before it leaves the operators.

`server-shell replay <log>` refuses a line of another build (and says which `git checkout` to make), reads every input back through the same parsers as the HTTP border, reruns it through the core's commit path (`Ledger::rerun`) and stops at the first line whose outcome differs, with its number, the logged and the replayed outcome, and a non-zero exit. `--from <journal>` starts from a journal instead of nothing, for a log that begins where that journal ended. `--emit-test <line>` prints that line as a test for `crates/server-core/src/incident.rs`. That the log replays is F7 in the spec: the model checker catches a store that writes the line after unlocking. Build with `GIT_SHA=$(git rev-parse --short HEAD) cargo build --release` so the log names the exact core; without it the sha is `dev`.

Android: see `apps/android/README.md`.
