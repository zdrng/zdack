# Tool Catalog (as of December 2026)

Versions are reference points from the time of writing. Check `cargo search <crate>` before use.

## The verification ladder

Each level catches errors the previous one cannot. Levels 0–4 are standard for every backend, level 5 is for especially critical cores.

| Level | What | Tool | Guarantee | Cost |
|---|---|---|---|---|
| 0 | Types | rustc + patterns from `patterns.md` | invalid states are unrepresentable | low, on every build |
| 1 | Strictness | clippy lints, `no_std` core, `overflow-checks` | no panics, no silent overflows, no hidden inputs | low |
| 1b | Binary purity | `crates/core-probe` for `wasm32v1-none` + wasm-tools | the compiled core, with every dependency, imports nothing: it has no way to reach a clock, randomness, files, the network or the environment | low, about a second |
| 2 | Tests | proptest, trybuild, boundary tests | properties for many inputs; type guarantees stay in place | medium |
| 3 | Model checking | `testkit::explore`, `testkit::noninterference` (`model_check.rs`) + teeth tests | **all** states of a small world, and all pairs of them one user cannot tell apart; the spec rejects broken implementations | medium |
| 3b | Spec validation | `testkit::survey` (vacuity, outcome coverage) + the catalogue (`catalogue.rs`) | every property applied at least once, every input kind × outcome kind reached or ruled out by an `X…`; what the spec allows that may not be intended is put to the human as questions | low, seconds |
| 4 | Symbolic | Kani | **all** values of a type, bounded loops | medium–high |
| 4b | Spec completeness | cargo-mutants + cargo-nextest (`verify.sh --full`, `/zdack:gaps`) | every mutant of a core crate is caught by a test or the spec, rejected by its types, or a reviewed equivalence: no behaviour the mutants reach is left unnamed | medium, minutes (before merge) |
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
- Core crates (listed in `zdack.toml`): `#![cfg_attr(not(test), no_std)]` + no runtime dependencies except other core crates + `unsafe` forbidden → no source-level way to I/O (and the binary check below confirms it for the compiled core)
- `[profile.release] overflow-checks = true`

### The core imports nothing (WebAssembly)

`no_std`, the dependency list and the lints are checked in the source. The binary check looks at what the compiler actually produced. In a WebAssembly module every capability is an explicit **import**: a clock, randomness, a file, a socket, an environment variable, a logger, another module's memory. A module with zero imports can only compute on its own memory and return values to whoever calls it.

- **The probe.** `crates/core-probe` (`cdylib`, not shipped, never run) depends on every core crate and on nothing else, and exports functions named after them (`domain_values`, `server_core_write`, `server_core_read`, `app_core_step`) that call the shells' entry points: `Sessions`, `Ledger::transact`/`Tx::decide`/`Tx::commit`, `Ledger::query`, `needs`/`answer`, `Ledger::restore`, `Rerun`, `update`, `view`, the domain parsers and `Cents`. Every input comes from the exports' parameters, and every variant is picked by one, so the optimizer cannot fold the calls away. It brings what a `no_std` module needs without imports: a panic handler that executes `unreachable`, and a bump allocator over the `memory.grow` instruction. Its lint table is the workspace's, word for word, except `unsafe_code = "deny"` (its two pieces of glue, `#[unsafe(no_mangle)]` exports and the `GlobalAlloc` impl, carry `#[expect(unsafe_code, reason = "…")]`; `forbid` cannot be lifted) and `unused_crate_dependencies = "deny"`.
- **The target.** `wasm32v1-none` has no `std` at all, so a core crate or any of its dependencies that needs `std` fails to build ("can't find crate for `std`"). On this target an `extern` function without a WebAssembly import module is a link error ("undefined symbol"); one with `#[link(wasm_import_module = "…")]`, as `wasm-bindgen` and the WASI bindings declare theirs, is an import. Both fail the step.
- **`verify.sh`, step "Core imports nothing"** (normal and `--full`, not `--quick`; about a second after the first build): builds a throwaway module whose dependency reads a clock through an import and requires the check to report it (the teeth); checks that the probe depends on exactly the crates in `zdack.toml`, exports a function named after each, and keeps the workspace's lints; builds the probe (and runs clippy on it for that target); lists its imports with `wasm-tools print`, cross-checked against the import count `wasm-tools objdump` reports, and fails naming every import. A missing `wasm-tools`, target or linker is an error, never a skip.
- **What it shows.** The compiled core and its whole dependency closure, as far as the probe's exports reach it, have no way to call the outside: every effect must leave as a return value (the app core's `Effect`s, the server's events and views).
- **What it does not show.** Core code that no export reaches is not in the module (add a call for every new public entry point). It says nothing about the native build's linkage (the shells link the core with `std` and the platform's libraries), about the shells, or about what the core computes (that is the spec's job). Memory tricks through `unsafe` are excluded by the lints, not by this check; a module that loops forever or traps still imports nothing.

### Validating the spec (vacuity, coverage, catalogue)

Verification answers "does the code meet the spec?". These answer "does the spec say something, and is it what the human means?" (pattern 23 in `patterns.md`).

- **`testkit::survey`** explores like `explore` and records labels per transition, each with its shortest trace (breadth-first: the first sighting is on a shortest trace). `testkit::judged(&verdicts)` turns a step's `(Verdict, name)` list into labels and fails on the first violation, so a survey is also a full model check.
- **Vacuity:** `never_applied`/`assert_applied` over the sightings of every world of the model check; `assert_vacuous` for the teeth (a world shrunk on purpose). `testkit::noninterference` fails as `Failure::Vacuous` when it compared no two states.
- **Outcome coverage:** `coverage`/`assert_covered(worlds, universe, ruled_out)`: missing, contradicted (with the shortest trace), unlisted.
- **Catalogue:** `cargo test --release -p <core> catalogue -- --nocapture`, a test that prints the outcome table and the open questions and fails on a stale `INTENDED` note. About two seconds for the template's server core, a tenth of a second for its app core.
- **Cost:** the survey keeps one trace per label, not per state; the template's main server world (10,876 states, 641,684 transitions with the queries as inputs) is surveyed in about one and a half seconds in release mode. The catalogue's history variable (what each key was first used for) makes its world larger; it runs one step shallower.
- **Limits:** bounded like the model check. A lens finds only the kind of surprise it looks for; questions are found on shortest traces.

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
| **cargo-mutants** (27.x) | Deliberately injects small changes into the core and checks whether a test or the spec notices. A survivor is behaviour nothing pins down: a missing property (`/zdack:gaps`). `.cargo/mutants.toml`: the spec and test-only files left out, release profile, lints capped, nextest, reviewed equivalences. See "Mutation testing in practice" below. |
| **cargo-nextest** (0.9) | Test runner; cargo-mutants uses it so that each mutant's tests stop at the first failure (`--max-fail=1:immediate`). |
| **bolero** (optional) | One harness for fuzzing, property tests and Kani at once. |
| **cargo-fuzz** (optional) | Coverage-guided fuzzing of parsers (`FromUntrusted` impls). |
| **loom** (shell) | Exhaustively permutes thread interleavings for code with locks/atomics. |
| **shuttle** (shell) | Randomized concurrency testing with reproducible schedules; scales further than loom. |

### Mutation testing in practice

The rule and the way to close a gap are in `patterns.md`, section 18; the command is `/zdack:gaps`.

- **`scripts/verify.sh --full`** (step "Mutation testing of the core crates") runs `cargo mutants --package <core>` for every crate in `zdack.toml` and fails on every `MISSED`, `TIMEOUT` or `UNTESTED` mutant, naming each one (`file:line:col: replace … with …`). `scripts/verify.sh --mutants` runs the step alone; extra arguments go to cargo-mutants (`--in-diff FILE` for the code a diff touches, `--re REGEX` for one mutant), and such a run says it is a selection.
- **Exit codes.** cargo-mutants exits 0 when every mutant was caught or unviable, 2 when one was missed, 3 when one timed out, 4 when the tests fail without a mutation. The step reads the outcome lists (`missed.txt`, `timeout.txt`, `caught.txt`, `unviable.txt` in `target/mutants/<crate>/mutants.out/`) and fails when they and the exit code disagree.
- **Settings** (`.cargo/mutants.toml`): `profile = "release"` (the model checks that kill most mutants take seconds in release and close to a minute in debug); `cap_lints = true` (a mutant that only a denied lint rejects is still tested; clippy is a separate step); `test_tool = "nextest"` with `--max-fail=1:immediate` (the first failing test ends the run, so a caught mutant never waits for the slowest check, and a timeout means that no test failed in time). Jobs: `CARGO_MUTANTS_JOBS` (default 4 in `verify.sh`).
- **`no_std` and unviable mutants.** cargo-mutants writes `vec![]`, `Box::new(…)` and `::std::iter::empty()` as replacements. In a `no_std` crate's normal build (which integration tests link) these names do not resolve, and the mutant counts as unviable without being tested. `verify.sh` therefore runs cargo-mutants on a copy of the project whose core crates link `std`; line numbers stay the same. In the template this turned four untested mutants into caught ones.
- **Equivalences** are `exclude_re` entries, one per line, under `# Equivalent: <why>`. cargo-mutants matches `exclude_re`/`--re` against the name with line and column (`crates/x.rs:12:5: replace …`), so write them as `\d+:\d+`. cargo-mutants 27.1 applies neither `--re` nor `exclude_re` to struct-field deletions (`delete field done from struct Todo expression`): those cannot be excluded and must be caught.
- **Cost** (the template on an aarch64 Mac, 4 jobs): `domain` 46 mutants in about 1 minute, `server-core` 82 in about 2.5 minutes, `app-core` 53 in about 1 minute; the whole step about 4.5 minutes. In debug mode with one job, `server-core` alone was on course for close to an hour (49 seconds of tests per mutant). While working, `--in-diff` tests only the mutants in changed code.
- **Limits.** cargo-mutants makes a fixed set of changes (function bodies, binary and unary operators, match arms and guards, struct fields). Code added beside the intended behaviour is the frame properties' job; a value the types forbid is not mutated into existence.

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

- **Prove value-level lemmas, not whole steps.** A harness takes scalars or fixed-size arrays from `kani::any()` and calls one small pure function: arithmetic (`Cents`), counters (`issue_id`/`advance` in `server-core`, `issue_request` in `app-core`), request order (`RequestId::sent_before` in `app-core`), authority rules over one todo or two rows (`owns`, `decide_guest`, `visible`), the journal's claim of a request (`Claim::of`/`Claim::request`), parsers on bounded input. It finishes in seconds. Whole steps over the state (`spec::check_step`, `decide` + `apply` on `BTreeMap`s, iterating a `Vec` of events) do not: measured with Kani 0.68, such a harness took 20 minutes or more and over 6 GB; one with two symbolic keys in one `BTreeMap` passed 15 GB within 5 minutes. Whole steps are the model checker's job. Even `decide` on a state with a single todo did not finish within 10 minutes; the ownership rule extracted from it (`owns`, one todo, every user and todo ID) verifies in about 2 seconds.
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
| **wasm-bindgen** + **tsify** | Web shell: the bridge (`bindings`, feature `web`) as WebAssembly, its types as TypeScript (`references/shell-web.md`). The crate and the CLI must be the same version. |
| **detekt**, **Konsist** | Kotlin lints and architecture tests (as unit tests). |
| **TypeScript** (strictest flags) + **typescript-eslint** (`strictTypeChecked`), **Playwright** | Web shell: types and lints with teeth, browser tests against the built page, the real server and both cores (`references/shell-web.md`). |

## G. Supply chain

| Tool | Purpose |
|---|---|
| **cargo-deny** (0.22) | Security advisories (RustSec), licenses, banned crates, wildcard versions, unknown sources. While building zdack it found a real advisory in `serde_json 1.0.154` and an unmaintained transitive dependency of UniFFI's code generator (documented as a scoped `ignore` in the template's `deny.toml`). |
| cargo-vet (optional) | Track human audits of dependencies. |
| cargo-semver-checks (optional) | Only for published libraries. |

## Installation (one-time)

```bash
cargo install --locked cargo-deny cargo-mutants cargo-nextest wasm-tools
rustup target add wasm32v1-none                              # the core as WebAssembly (the Nix shell's rustc has it)
cargo install --locked kani-verifier && cargo kani setup     # downloads its own nightly + CBMC; not in nixpkgs
cargo install --locked sqlx-cli --no-default-features --features postgres   # if using sqlx
```
