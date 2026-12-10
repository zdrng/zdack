---
name: verify
description: Use in a zdack project to run the Definition of Done (scripts/verify.sh), explain failures in plain words and fix their cause without weakening any check.
argument-hint: "[--quick | --full]"
---

# zdack: verify

Run `scripts/verify.sh $ARGUMENTS` from the project root, with the user's arguments if any (no argument = all fast levels; `--full` = plus Kani and mutation testing, before merge or release).

## Reading failures

| Step | Typical cause | Correct fix | Forbidden fix |
|---|---|---|---|
| Formatting | unformatted code | `cargo fmt --all` | – |
| Lints | `unwrap`, indexing, `as`, arithmetic, wildcard match, `#[allow]` | change the code: `?`, `get()`, `TryFrom`, `checked_*`, explicit arms, `#[expect(.., reason)]` only if truly justified | relaxing a lint, adding `#[allow]` |
| Core purity | `std` use or a new dependency in a core crate | move I/O to the shell, pass data in; or ask the user to approve the dependency in `zdack.toml` | removing `no_std` |
| Core imports nothing | an import listed (a core crate or an allowed dependency reaches the outside), "can't find crate for `std`", "undefined symbol", or a core crate missing from `crates/core-probe` | pass the value into the core as data or return the request as an effect; drop or replace the dependency (ask the user: `allowed-deps` is theirs); add the crate and calls to its entry points to the probe; a missing `wasm-tools`, `wasm32v1-none` target or `lld` is a tool problem (`nix develop` provides them) | removing the step or the probe, deleting a probe export to hide an import, a skip |
| Model check | a property is violated | read the shortest trace and the property name; fix the logic | changing `spec.rs` without approval |
| Spec teeth | a broken implementation passes | the spec is too weak: propose a stronger property to the user | deleting the broken implementation |
| Noninterference | `N1`/`N2` with two states and two traces | another user's data reaches the observer: remove the flow; if intended, propose a `D…` declassification to the user | widening `Seen` or `Released` without approval |
| trybuild | a forbidden program now compiles, or the message changed | restore the guarantee; if only the wording changed, review and re-snapshot | `TRYBUILD=overwrite` without reading the diff |
| Docs | broken intra-doc link, missing docs | fix the docs | – |
| Bridge | bindings fail to generate | make FFI types plain (`String`, ints, `Vec`, `Option`, enums) | – |
| cargo-deny | advisory, license, wildcard version | update or replace the dependency; a scoped `ignore` only with a reason and the user's OK | blanket ignores |
| Kani | harness fails or unwinding too small | fix the logic, or raise `#[kani::unwind]` deliberately | deleting the harness |
| Kani | CBMC runs out of time or memory | prove a smaller value-level lemma (see `tooling.md`, "Kani in practice") | deleting the harness, claiming it as proven |
| Kani | installed but cannot run (e.g. `gcc` missing for `goto-cc`) | fix the toolchain (`nix develop` provides it); report Kani as not run | treating it as skipped or proven |
| Mutants | a mutant survives outside `spec.rs` | add a property (with approval) or a boundary test | excluding the file |

Rules: fix causes, not symptoms. If the only fix is a spec or rule change, stop and ask the user, explaining the trade-off.

## Report

- green or red, per step
- what each relevant property is: **guaranteed by types / exhaustively checked (bounded) / symbolically proven / tested**
- skipped steps and why (e.g. "Kani not installed – install with `cargo install --locked kani-verifier && cargo kani setup`")
