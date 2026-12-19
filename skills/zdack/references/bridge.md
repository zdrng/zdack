# The core ↔ shell bridge

One protocol for every UI, whatever the framework:

```
UI ──UiEvent──▶ App::dispatch ──▶ app_core::update ──▶ (Model, Vec<Effect>)
UI ◀──Update { screen: Screen, effects: Vec<HttpEffect> }──┘
UI executes each HttpEffect ──UiEvent::HttpDone { request_id, result }──▶ App::dispatch
```

- `Screen` is plain data for drawing. It already contains every decision (`can_submit`, `draft_error`, `changing`).
- `HttpEffect` is a request the core wants executed. The UI never decides *whether* to call the server.
- Randomness (idempotency keys) and time enter as event fields.
- Data from the server is untrusted too: the bridge parses it (an invalid title turns the response into `Failure::Protocol`).

## Crates

| Crate | Role |
|---|---|
| `app-core` | `update`, `view`, spec. `no_std`, no FFI types. |
| `bindings` | Plain mirror types + translation, one set for every shell. Feature `uniffi` (default): `uniffi::Record/Enum` derives and the `App` object (the model in a `Mutex`) for Kotlin/Swift. Feature `web`: `serde` + `tsify` derives and `web::WebApp` for TypeScript. Part of the shell. Built as `cdylib` named `zdack_app`. |
| `bindgen` | Build-time `uniffi-bindgen` binary. Never shipped. |

## Generate the Kotlin code

```bash
cargo build -p bindings
cargo run -p bindgen --bin uniffi-bindgen -- generate \
  --library target/debug/libzdack_app.so --language kotlin --out-dir <android>/app/src/main/java
```

`scripts/verify.sh` regenerates into a temp dir on every run, so a bridge that cannot export fails the build. Android builds use `cargo ndk` (see `apps/android/README.md`). For Kotlin Multiplatform (Android + iOS from Kotlin) use a UniFFI KMP generator (Gobley, or Ubique's plugin); the Rust side stays the same. For the web, the same crate builds for `wasm32-unknown-unknown` with `--no-default-features --features web`, and `wasm-bindgen` generates the JavaScript glue and the TypeScript declarations: `pnpm bridge` in `apps/web` (`references/shell-web.md`). `verify.sh` regenerates them and type-checks the web shell against them on every run.

## Adding something

**A new user action**
1. `/zdack:spec`: add the `Event` variant in `app-core`, properties (P + F), extend `all_events()` in `model_check.rs`.
2. `/zdack:feature`: implement in `update`.
3. Mirror it in `bindings`: add the `UiEvent` variant and the arm in `to_core_event` (the exhaustive `match` forces this).
4. Regenerate Kotlin and the web bridge (`pnpm bridge`). The Kotlin compiler points at every `when` that must handle it, the TypeScript compiler and ESLint at every `switch`.

**A new effect** – same, with `ApiCall`, `Call`, `to_effect`, and a branch in the shell's `EffectRunner`.

**A new screen field** – add it to `ViewModel` and `view`, add a property that pins its meaning (like `button_tells_the_truth`), then mirror it in `Screen` and `to_screen`.

## Rules

- No logic in `bindings`: translation only. If a translation needs a decision, the decision belongs in `app-core`.
- Every answer goes back as `HttpDone`, late or out of order ones too: the shell never cancels, drops or reorders them. Whether an answer is stale (a list asked for before a change the core has since confirmed) is the core's decision, from the order of its request IDs (`references/patterns.md`, section 16).
- FFI records are plain: `String`, integers, `bool`, `Vec`, `Option`, enums. Strict types stay inside Rust.
- Every type carries the derives of both front ends, each behind its feature (`cfg_attr`), so the two protocols cannot drift apart. An enum with data is tagged by `type` for TypeScript; a `u64` field gets `#[cfg_attr(feature = "web", tsify(type = "bigint"))]`.
- `dispatch` returns `Err(BridgeError)` only for shell bugs (e.g. a malformed key), never for user mistakes – those are part of the `Screen`.
- Mutex poisoning is recovered (`unwrap_or_else(PoisonError::into_inner)`); the model is always valid because `update` is total.
