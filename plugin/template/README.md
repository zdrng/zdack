# zdack project

Created from the zdack template. A todo app that shows every zdack pattern end to end; replace it feature by feature with `/zdack:spec` and `/zdack:feature`.

```
zdack.toml               zdack version, core crates + allowed dependencies (hooks activate here)
crates/
  domain/                Untrusted, Secret, typed IDs, Title, NonEmpty, Cents, IdempotencyKey
  server-core/           Ledger: transact/decide/commit (writes), query (reads), restore; spec.rs (I1, P1–P11, F1–F6, U1–U5, N1–N2, D1), model checks, teeth tests, Kani
  app-core/              update/view, spec.rs (I1–I2, P1–P7, F1–F10, U1–U8), model check, teeth test
  server-shell/          axum HTTP shell (Idempotency-Key header, bearer tokens, one JSON log line per request, JSON-lines journal)
  bindings/              UniFFI bridge → Kotlin/Swift
  bindgen/               uniffi-bindgen tool (build time only)
  testkit/               breadth-first model checker with shortest counterexamples, and a two-run noninterference check
apps/android/            Kotlin/Compose shell (renders Screen, executes effects)
scripts/verify.sh        Definition of Done
```

## Run

```bash
scripts/verify.sh              # format, lints, core purity, tests, docs, bridge, cargo-deny, Kani if installed
scripts/verify.sh --full       # + Kani mandatory + mutation testing
cargo run -p server-shell      # http://127.0.0.1:3000, tokens: alice-token, bob-token
cargo run -p server-shell -- --journal todos.jsonl   # the same, persisted and restored on restart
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

Every request that reaches the core is logged as one JSON line on stdout: `git_sha`, the parsed `input` and the `outcome` (for a read only whether it was found, never the view's content). Build with `GIT_SHA=$(git rev-parse --short HEAD) cargo build --release` so the log names the exact core; without it the sha is `dev`.

Android: see `apps/android/README.md`.
