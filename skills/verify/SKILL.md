---
name: verify
description: Use in a zdack project to run the Definition of Done (scripts/verify.sh), explain failures in plain words and fix their cause without weakening any check.
argument-hint: "[--quick | --full]"
---

# zdack: verify

Run `scripts/verify.sh $ARGUMENTS` from the project root, with the user's arguments if any (no argument = all fast levels; `--full` = plus Kani and mutation testing, before merge or release).

The mutation step (`--full`, or alone with `--mutants`) runs cargo-mutants on every core crate and must end with every mutant caught by a test or the spec, rejected by the compiler, or listed as a reviewed equivalence. A red mutation step is a gap in the spec, not in the tests: fix it with `/zdack:gaps`. It runs on a copy of the project whose core crates link `std`, so that replacements such as `vec![]` compile; outcomes are in `target/mutants/<crate>/mutants.out/` (`missed.txt`, `diff/`).

## Reading failures

| Step | Typical cause | Correct fix | Forbidden fix |
|---|---|---|---|
| Formatting | unformatted code | `cargo fmt --all` | – |
| Lints | `unwrap`, indexing, `as`, arithmetic, wildcard match, `#[allow]` | change the code: `?`, `get()`, `TryFrom`, `checked_*`, explicit arms, `#[expect(.., reason)]` only if truly justified | relaxing a lint, adding `#[allow]` |
| Core purity | `std` use or a new dependency in a core crate | move I/O to the shell, pass data in; or ask the user to approve the dependency in `zdack.toml` | removing `no_std` |
| Core imports nothing | an import listed (a core crate or an allowed dependency reaches the outside), "can't find crate for `std`", "undefined symbol", or a core crate missing from `crates/core-probe` | pass the value into the core as data or return the request as an effect; drop or replace the dependency (ask the user: `allowed-deps` is theirs); add the crate and calls to its entry points to the probe; a missing `wasm-tools`, `wasm32v1-none` target or `lld` is a tool problem (`nix develop` provides them) | removing the step or the probe, deleting a probe export to hide an import, a skip |
| Model check | a property is violated | read the shortest trace and the property name; fix the logic | changing `spec.rs` without approval |
| Spec teeth | a broken implementation passes | the spec is too weak: propose a stronger property to the user | deleting the broken implementation |
| Vacuity | `VACUOUS SPECIFICATION`: a property never applied (its premise never held), e.g. `P5 deleted_stays_deleted` in a world without deletes | the property was never checked. Extend the world until its premise holds: add the missing input to `all_requests()`/`all_events()`, raise the depth, or add a start (a boundary state). If its premise can never hold, the property is wrong: tell the user and propose a fix (spec change) | deleting the property, returning `Holds` where the premise does not hold, removing a name from `FRAMES` |
| Outcome coverage | `NOT REACHED`: an input kind × outcome kind that the world never reaches and the spec does not rule out | extend the world (an input, depth, a start such as the template's `one_id_left`); if it cannot happen by design, propose an `X…` statement in `ruled_out` saying why, in plain words (spec change, approval) | ruling an outcome out to get green without the user's approval, shrinking `ALL` |
| Outcome coverage | `RULED OUT BUT REACHED`: the code reaches an outcome an `X…` excludes, with the shortest trace | the code does something the spec says cannot happen: fix the code; if the `X…` is wrong, ask the user | deleting the `X…` |
| Outcome coverage | `NOT IN THE LIST OF KINDS`: a kind was reached that `ALL` does not list | add it to `ALL` and decide its combinations in `ruled_out` (approval) | – |
| Catalogue | `stale note in spec::INTENDED` | the behaviour the user confirmed no longer happens: tell the user what changed, and remove or rewrite the note with their approval | deleting the note silently |
| Noninterference | `N1`/`N2` with two states and two traces | another user's data reaches the observer: remove the flow; if intended, propose a `D…` declassification to the user | widening `Seen` or `Released` without approval |
| trybuild | a forbidden program now compiles, or the message changed | restore the guarantee; if only the wording changed, review and re-snapshot | `TRYBUILD=overwrite` without reading the diff |
| Docs | broken intra-doc link, missing docs | fix the docs | – |
| Bridge | bindings fail to generate | make FFI types plain (`String`, ints, `Vec`, `Option`, enums) | – |
| cargo-deny | advisory, license, wildcard version | update or replace the dependency; a scoped `ignore` only with a reason and the user's OK | blanket ignores |
| Kani | harness fails or unwinding too small | fix the logic, or raise `#[kani::unwind]` deliberately | deleting the harness |
| Kani | CBMC runs out of time or memory | prove a smaller value-level lemma (see `tooling.md`, "Kani in practice") | deleting the harness, claiming it as proven |
| Stop gate (hook) | `cargo: command not found`, a tool missing, or "verify could not run: `dev-shell` …", while the same check is green inside the project's dev shell | the hooks run outside the dev shell: propose `dev-shell = [...]` in `[zdack]` of `zdack.toml` to the user (a rule file: their approval), or fix the value they set | running the checks some other way and reporting them green, editing the hook's state |
| Kani | installed but cannot run (e.g. `gcc` missing for `goto-cc`) | fix the toolchain (`nix develop` provides it); report Kani as not run | treating it as skipped or proven |
| Mutants | `MISSED <file:line:col>: replace … with …`: a change to a core crate that every test and the whole spec still pass; the code does something nothing pins down | `/zdack:gaps`: say in plain words which behaviour is not pinned down, and propose the rule that tells the code from the mutant (a property, a sharper property, a narrower frame, a coverage statement, a wider world or a boundary test that runs the spec; spec change, approval) | a test that only kills the mutant without stating a rule, an `exclude_globs` entry, `examine_re`, `#[mutants::skip]`, an equivalence for a mutant that does change behaviour |
| Mutants | `TIMEOUT`: no test failed before the time limit (the tests stop at the first failure, so nothing caught it) | read the patch: a loop that no longer ends, or a slow mutant the tests cannot tell apart; treat it like a missed one (`/zdack:gaps`) | raising `timeout_multiplier` without a measured reason and the user's approval |
| Mutants | `UNTESTED`: the replacement did not resolve even in the copy with `std` linked | a tool problem: report it with the mutant's log | counting it as rejected by the compiler |
| Mutants | an equivalence in `.cargo/mutants.toml` without its `# Equivalent:` comment, or one that names no mutant (stale) | add the reason in plain words for the user to review; a stale one: the code changed, so remove it, or review the reason again for the mutant it was meant for (approval) | widening the regex until it matches something |
| Mutants | a core file left out that is not the spec or test-only code | remove it from `exclude_globs` and kill its mutants | – |
| Mutants | the teeth (a planted unpinned branch) are not reported, or cargo-mutants' exit code and outcome lists disagree | a tool problem (cargo-mutants or cargo-nextest version, the config); fix the tool; the step cannot be trusted until then | skipping the step |

Rules: fix causes, not symptoms. If the only fix is a spec or rule change, stop and ask the user, explaining the trade-off.

Open questions in the catalogue (`cargo test --release -p <core> catalogue -- --nocapture`) do not make `verify.sh` red: they are behaviour the spec allows that the user has not decided on. Mention the number of open questions per core in the report, and offer to go through them (`/zdack:spec`).

## Report

- green or red, per step
- what each relevant property is: **guaranteed by types / exhaustively checked (bounded) / symbolically proven / tested**
- with `--full`: mutants per core crate (caught, rejected by the compiler, missed, timeouts, reviewed equivalences); every surviving one is a gap for `/zdack:gaps`, never "tested"
- skipped steps and why (e.g. "Kani not installed – install with `cargo install --locked kani-verifier && cargo kani setup`")
