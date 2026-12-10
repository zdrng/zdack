# Tool Catalog (as of December 2026)

Versions are reference points from the time of writing. Check `cargo search <crate>` before use.

## The verification ladder

Each level catches errors the previous one cannot. Levels 0–4 are standard for every backend, level 5 is for especially critical cores.

| Level | What | Tool | Guarantee | Cost |
|---|---|---|---|---|
| 0 | Types | rustc + patterns from `patterns.md` | invalid states are unrepresentable | low, on every build |
| 1 | Strictness | clippy lints, `no_std` core, `overflow-checks` | no panics, no silent overflows, no hidden inputs | low |
| 2 | Tests | proptest, trybuild, boundary tests | properties for many inputs; type guarantees stay in place | medium |
| 3 | Model checking | `testkit::explore`, `testkit::noninterference` (`model_check.rs`) + teeth tests | **all** states of a small world, and all pairs of them one user cannot tell apart; the spec rejects broken implementations | medium |
| 4 | Symbolic | Kani | **all** values of a type, bounded loops | medium–high |
| 4b | Test quality | cargo-mutants | the specification actually detects bugs | high (CI) |
| 5 | Deductive | Verus, Aeneas→Lean, Creusot | unbounded proofs | high, critical cores only |

## A. Types & construction

| Crate | Purpose | Notes |
|---|---|---|
| **nutype** (0.8) | Newtypes with `sanitize`/`validate`, serde included | Default choice for domain values. Never enable the `new_unchecked` feature. |
| **refined** (0.3) | Predicate in the type: `Refinement<u8, ClosedInterval<0,100>>` | When the bound should appear in the signature. `implication`/`arithmetic` require nightly, `optimized` uses `unsafe` → avoid both. |
| **bon** (3.10) | Typestate builders: missing required field = compiler error | Instead of constructors with many parameters. |
| **thiserror** (2) | Error enums | Errors are enums, never `String`/`anyhow` in the core. `anyhow` at most in `main`. |
| `core::num::NonZero*` | Numbers ≠ 0 | Part of std. |

## B. Compiler strictness

- Template `Cargo.toml`: lint set (panics, arithmetic, wildcards, `#[allow]` forbidden)
- Template `clippy.toml`: hidden inputs forbidden (`SystemTime::now`, `env::var`), `HashMap` forbidden
- Core crates (listed in `zdack.toml`): `#![cfg_attr(not(test), no_std)]` + no runtime dependencies except other core crates → I/O is **technically impossible**
- `[profile.release] overflow-checks = true`

## C. Boundaries: generate types instead of writing them

Everything coming from outside is translated **once**, at the boundary, into strict types.

| Boundary | Tool | What it guarantees |
|---|---|---|
| SQL | **sqlx** (0.9) `query!`/`query_as!` | SQL is checked at compile time against the real schema (syntax, column types, nullability). For CI: `cargo sqlx prepare` produces `.sqlx/` (offline mode); commit it. |
| JSON Schema → Rust | **typify** | Types via `build.rs`, `import_types!` or `cargo typify`. |
| OpenAPI → client | **progenitor** | Typed client from OpenAPI 3.0. |
| Rust → OpenAPI (server) | e.g. **utoipa** or **dropshot** | The spec is generated from the code, so the two cannot drift apart. |
| Authorization | **cedar-policy** + **cedar-policy-symcc** | Policies separate from code; the symbolic compiler proves properties (e.g. "the policy never allows X") with counterexamples. Cedar itself is modeled and proven in Lean. |

**Rule:** Generated code is never edited by hand. When the schema changes, regenerate, and the compiler shows every affected place.

## D. Tests that check more than examples

| Tool | Purpose |
|---|---|
| **proptest** (1.x) | Properties over random inputs with shrinking (minimal counterexample). |
| **trybuild** (1.x) | Negative proofs: forbidden code does not compile, with an exactly compared error message. |
| **cargo-mutants** (27.x) | Deliberately injects bugs and checks whether tests/specification catch them. Exposes missing progress properties. `.cargo/mutants.toml`: exclude `spec.rs` and `proofs.rs`. |
| **bolero** (optional) | One harness for fuzzing, property tests and Kani at once. |
| **cargo-fuzz** (optional) | Coverage-guided fuzzing of parsers (`FromUntrusted` impls). |
| **loom** (shell) | Exhaustively permutes thread interleavings for code with locks/atomics. |
| **shuttle** (shell) | Randomized concurrency testing with reproducible schedules; scales further than loom. |

## E. Formal verification

| Tool | Approach | Maturity | When |
|---|---|---|---|
| **Kani** (0.68) | Bit-precise model checker (CBMC) on plain Rust; `kani::any()` = all values | Production use (AWS, Firecracker, Rust std verification). Function contracts still unstable (`-Z function-contracts`). | **Default.** Harnesses in `proofs.rs` behind `#[cfg(kani)]`, value-level (see below). Needs its own nightly toolchain (`cargo kani setup`). |
| **Verus** | Deductive, SMT-based; specs and proofs in Rust syntax (`verus!`, `requires`/`ensures`) | Active (Microsoft Research and others), proven on systems software; a lot of research on AI-generated Verus proofs. Supports a subset of Rust. | Critical cores (money, authorization decisions) when unbounded proofs are needed. |
| **Aeneas / hax → Lean** | Translates safe Rust into pure Lean 4; proofs in Lean | Production use in cryptography (Microsoft SymCrypt). hax 0.4 has a Lean backend via Charon/Aeneas. | When proofs should stay separate from the code (code remains plain Rust). |
| **Creusot** | Deductive via Why3 | Active, monthly releases (0.9, Jan 2026), still experimental. | Alternative to Verus for safe Rust. |
| **Flux** | Refinement types (`i32{v: v > 0}`) as attributes | Research stage, needs a pinned nightly. | Watch. Conceptually ideal for this approach. |
| Rust-native contracts | `#[requires]`/`#[ensures]` in the compiler | Nightly only, experimental (tracking issue #128044). | Watch. |
| ~~Prusti~~ | – | No longer maintained. | Do not use. |

### Kani in practice

- **Prove value-level lemmas, not whole steps.** A harness takes scalars or fixed-size arrays from `kani::any()` and calls one small pure function: arithmetic (`Cents`), counters (`issue_id`/`advance` in `server-core`, `issue_request` in `app-core`), authority rules over one todo or two rows (`owns`, `decide_guest`, `visible`), the journal's claim of a request (`Claim::of`/`Claim::request`), parsers on bounded input. It finishes in seconds. Whole steps over the state (`spec::check_step`, `decide` + `apply` on `BTreeMap`s, iterating a `Vec` of events) do not: measured with Kani 0.68, such a harness took 20 minutes or more and over 6 GB; one with two symbolic keys in one `BTreeMap` passed 15 GB within 5 minutes. Whole steps are the model checker's job. Even `decide` on a state with a single todo did not finish within 10 minutes; the ownership rule extracted from it (`owns`, one todo, every user and todo ID) verifies in about 2 seconds.
- **Split the work.** When a state machine depends on a value range the small world cannot reach (a counter near `u32::MAX`), extract the arithmetic into a function, prove it for every value with Kani, and let the model checker show that `decide`/`apply` use it correctly; add a boundary test that runs the whole spec at the extreme values.
- **Keep `sort` out of a lemma.** The standard library's sort does not unwind under CBMC (its pivot selection recurses). The template's read path proves the visibility filter (`visible`) and leaves the sorting in `answer` to the model checker.
- **Teeth.** Break the function on purpose once (e.g. drop the `+ 1` in `advance`) and watch the harness fail before trusting it.
- **A harness that cannot finish is not a proof.** Shrink it to a lemma; never delete it to get green, never claim it.
- **`verify.sh` reports one of three outcomes:** Kani missing (skipped, nothing is symbolically proven; an error with `--full`), Kani installed but unable to run (an error: a tool problem, not a proof result), or Kani ran (verified/failed/total harnesses per core crate). A core crate without harnesses is listed as such; nothing in it may be called symbolically proven.
- **C toolchain.** Kani links each proof with CBMC's `goto-cc`, which preprocesses C with `gcc`. On macOS `gcc` is Apple's clang shim, which does not work inside a Nix shell (`error: tool 'gcc' not found`); the zdack dev shell provides a `gcc` that is its own clang.

## F. Bridge and shells

| Tool | Purpose |
|---|---|
| **UniFFI** (0.33) | Generates Kotlin/Swift bindings from Rust types. Used by Mozilla in Firefox for Android/iOS. MPL-2.0. |
| **cargo-ndk** | Builds the bridge for Android ABIs into `jniLibs`. |
| **Gobley** / Ubique `uniffi-kotlin-multiplatform-bindings` | UniFFI for Kotlin Multiplatform (Android + iOS from Kotlin). |
| **wasm-bindgen** + **tsify** | Web shell: `app-core` as WebAssembly with TypeScript types (zdack v2 profile). |
| **detekt**, **Konsist** | Kotlin lints and architecture tests (as unit tests). |
| **typescript-eslint** (`strict-type-checked`), branded types (Zod 4, Valibot, Effect, ArkType) | TypeScript shells (v2 profile). |

## G. Supply chain

| Tool | Purpose |
|---|---|
| **cargo-deny** (0.22) | Security advisories (RustSec), licenses, banned crates, wildcard versions, unknown sources. While building zdack it found a real advisory in `serde_json 1.0.154` and an unmaintained transitive dependency of UniFFI's code generator (documented as a scoped `ignore` in the template's `deny.toml`). |
| cargo-vet (optional) | Track human audits of dependencies. |
| cargo-semver-checks (optional) | Only for published libraries. |

## Installation (one-time)

```bash
cargo install --locked cargo-deny cargo-mutants
cargo install --locked kani-verifier && cargo kani setup     # downloads its own nightly + CBMC; not in nixpkgs
cargo install --locked sqlx-cli --no-default-features --features postgres   # if using sqlx
```
