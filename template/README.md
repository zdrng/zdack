# zdack project

Created from the zdack template. A todo app that shows every zdack pattern end to end; replace it feature by feature with `/zdack:spec` and `/zdack:feature`.

```
zdack.toml               zdack version, core crates + allowed dependencies (hooks activate here)
crates/
  domain/                Untrusted, Secret, typed IDs, Title, NonEmpty, Cents, IdempotencyKey
  server-core/           Ledger: transact/decide/commit (writes), query (reads), restore, rerun (replay); spec.rs (I1, P1–P11, F1–F7, U1–U5, N1–N2, D1, X1–X5), model checks (with vacuity and outcome coverage), teeth tests, Kani, incident.rs (log lines as tests), catalogue.rs (outcomes and open questions)
  app-core/              update/view, spec.rs (I1–I2, P1–P7, F1–F10, U1–U8, X1–X5), model check (with vacuity and outcome coverage), teeth test, catalogue.rs
  server-shell/          axum HTTP shell (Idempotency-Key header, bearer tokens, a replayable JSON request log, JSON-lines journal, `replay`)
  bindings/              UniFFI bridge → Kotlin/Swift
  bindgen/               uniffi-bindgen tool (build time only)
  testkit/               breadth-first model checker with shortest counterexamples, a two-run noninterference check, and surveys for vacuity and outcome coverage
  core-probe/            the core crates as one WebAssembly module that must import nothing (not shipped, never run)
apps/android/            Kotlin/Compose shell (renders Screen, executes effects)
scripts/verify.sh        Definition of Done
```

## Run

```bash
scripts/verify.sh              # format, lints, core purity, core imports nothing (WebAssembly), tests, docs, bridge, cargo-deny, Kani if installed
scripts/verify.sh --full       # + Kani mandatory + mutation testing
cargo test --release -p server-core catalogue -- --nocapture   # every outcome's shortest trace, and the open questions
cargo test --release -p app-core catalogue -- --nocapture      # the same for the app
cargo run -p server-shell      # http://127.0.0.1:3000, tokens: alice-token, bob-token
cargo run -p server-shell -- --journal todos.jsonl   # the same, persisted and restored on restart
cargo run -p server-shell > requests.jsonl           # the request log is stdout, diagnostics stderr
cargo run -p server-shell -- replay requests.jsonl   # rerun it through the core, stop at the first difference
cargo run -p server-shell -- replay requests.jsonl --emit-test 3   # line 3 as a core test
```

```bash
curl -X POST localhost:3000/todos -H 'Authorization: Bearer alice-token' \
  -H 'Idempotency-Key: 0123456789abcdef0123456789abcdef' \
  -H 'Content-Type: application/json' -d '{"title":"Buy milk"}'      # 201 {"id":0}
# same request again                                                   # 200 {"duplicate":true}
curl localhost:3000/todos -H 'Authorization: Bearer alice-token'       # 200 [{"id":0,"title":"Buy milk","done":false}]
curl localhost:3000/todos/0 -H 'Authorization: Bearer bob-token'       # 404: foreign and missing look the same
```

Every read and every write goes through `server-core` (complete mediation): the shell holds the core's `Ledger` in a `Mutex` and writes through `ledger.transact(|tx| { let d = tx.decide(&envelope); tx.commit(d, persist) })`, reads through `ledger.query`. It cannot read or change the state, construct or apply an `Event`, or commit a decision made in another transaction; `tests/ui` in `server-core` proves it, and the model checker runs two concurrent requests in every interleaving. With `--journal`, every accepted request is appended as one JSON line before it is applied, and at startup `Ledger::restore` decides every line again; a line the core would not decide the same way stops the start. The one unproven step of authority is `authenticate` in the shell, where a bearer token becomes a user; the journal is trusted for who asked. What one user is told never depends on another user's data (N1, N2), except for one declared flow: todo IDs are one sequence for everyone, so a new todo's ID tells its creator how many todos were created before it (D1). Idempotency keys belong to their requester.

Every request is logged as one JSON line on stdout (diagnostics go to stderr), written under the store's lock, so the log order is the commit order. A line that reached the core holds `git_sha`, the `input` as the core received it (the user `authenticate` resolved, never the token; the key; the parsed command or query) and the `outcome` as data (the events or the refusal; for a read only the IDs it answered with, never the titles). A request refused at the border gets a `"record":"refused"` line with the route and the reason, and nothing to replay. The log holds user IDs, titles and log messages: treat it as personal data and pseudonymize before it leaves the operators.

`server-shell replay <log>` refuses a line of another build (and says which `git checkout` to make), reads every input back through the same parsers as the HTTP border, reruns it through the core's commit path (`Ledger::rerun`) and stops at the first line whose outcome differs, with its number, the logged and the replayed outcome, and a non-zero exit. `--from <journal>` starts from a journal instead of nothing, for a log that begins where that journal ended. `--emit-test <line>` prints that line as a test for `crates/server-core/src/incident.rs`. That the log replays is F7 in the spec: the model checker catches a store that writes the line after unlocking. Build with `GIT_SHA=$(git rev-parse --short HEAD) cargo build --release` so the log names the exact core; without it the sha is `dev`.

Android: see `apps/android/README.md`.
