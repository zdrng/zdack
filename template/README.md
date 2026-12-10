# zdack project

Created from the zdack template. A todo app that shows every zdack pattern end to end; replace it feature by feature with `/zdack:spec` and `/zdack:feature`.

```
zdack.toml               zdack version, core crates + allowed dependencies (hooks activate here)
crates/
  domain/                Untrusted, Secret, typed IDs, Title, NonEmpty, Cents, IdempotencyKey
  server-core/           decide/apply (writes), query (reads), spec.rs (I1, P1–P10, F1–F5), model check, teeth test, Kani
  app-core/              update/view, spec.rs (I1–I2, P1–P7, F1–F10), model check, teeth test
  server-shell/          axum HTTP shell (Idempotency-Key header, bearer tokens, one JSON log line per request)
  bindings/              UniFFI bridge → Kotlin/Swift
  bindgen/               uniffi-bindgen tool (build time only)
  testkit/               breadth-first model checker with shortest counterexamples
apps/android/            Kotlin/Compose shell (renders Screen, executes effects)
scripts/verify.sh        Definition of Done
```

## Run

```bash
scripts/verify.sh              # format, lints, core purity, tests, docs, bridge, cargo-deny, Kani if installed
scripts/verify.sh --full       # + Kani mandatory + mutation testing
cargo run -p server-shell      # http://127.0.0.1:3000, tokens: alice-token, bob-token
```

```bash
curl -X POST localhost:3000/todos -H 'Authorization: Bearer alice-token' \
  -H 'Idempotency-Key: 0123456789abcdef0123456789abcdef' \
  -H 'Content-Type: application/json' -d '{"title":"Buy milk"}'      # 201 {"id":0}
# same request again                                                   # 200 {"duplicate":true}
curl localhost:3000/todos -H 'Authorization: Bearer alice-token'       # 200 [{"id":0,"title":"Buy milk","done":false}]
curl localhost:3000/todos/0 -H 'Authorization: Bearer bob-token'       # 404: foreign and missing look the same
```

Every read and every write goes through `server-core` (complete mediation): writes through `decide`/`apply`, reads through `query`. The shell holds the `State` but cannot read or change it, and cannot construct an `Event`; `tests/ui` in `server-core` proves it. The one unproven step of authority is `authenticate` in the shell, where a bearer token becomes a user.

Every request that reaches the core is logged as one JSON line on stdout: `git_sha`, the parsed `input` and the `outcome` (for a read only whether it was found, never the view's content). Build with `GIT_SHA=$(git rev-parse --short HEAD) cargo build --release` so the log names the exact core; without it the sha is `dev`.

Android: see `apps/android/README.md`.
