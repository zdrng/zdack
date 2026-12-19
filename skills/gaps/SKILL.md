---
name: gaps
description: Use in a zdack project to find behaviour the spec does not pin down. Runs mutation testing on the core crates and turns every surviving mutant into a proposed property (or, only when the change cannot alter behaviour, a justified equivalence) for the user's approval.
argument-hint: "[--in-diff <base branch or commit>]"
---

# zdack: gaps – every surviving mutant is a missing property or a justified equivalence

Scope: $ARGUMENTS
(If the line above still shows a placeholder, use what the user asked for in their message. With nothing given: every core crate in `zdack.toml`, whole. With `--in-diff <base>`: first the code changed since `<base>`, then the whole run.)

A mutant is a small change cargo-mutants makes to the code: a condition flipped (`>` → `>=`), an operator swapped, a function body replaced by a default value, a match arm deleted. If every test and the whole spec still pass, the mutant **survives** (cargo-mutants: `MISSED`). Then the code does something that nothing names: the original and the mutant are both "correct", so whatever the code does at that point is room for an effect nobody decided. The goal is that nothing the core does is left unnamed.

Read the `zdack` skill first if it is not loaded, and `references/patterns.md`, section 18.

## 1. Run

From the project root, in the dev shell if the project has one:

- **Whole crates:** `scripts/verify.sh --mutants` runs exactly the mutation step of `scripts/verify.sh --full`: its teeth, the checks on what is left out and on the equivalences, and cargo-mutants on every core crate in `zdack.toml`.
- **Only what changed** (fast, while working): `git diff <base> > target/changes.diff`, then `scripts/verify.sh --mutants --in-diff target/changes.diff`. One mutant: `scripts/verify.sh --mutants --re '<its name>'`. Such a run says it is a selection; the final word is a whole run, because a change can leave old code unpinned.
- Do not run `cargo mutants` by hand for the verdict: the step runs it on a copy of the project whose core crates link `std`, so that replacements such as `vec![]` compile in a `no_std` crate; by hand those mutants count as unviable without being tested.

Results are in `target/mutants/<core>/mutants.out/`: `missed.txt`, `timeout.txt`, `caught.txt`, `unviable.txt`, one line per mutant (`file:line:col: replace … with …`), `diff/` with each mutant as a patch, and `log/` with each mutant's build and test output. Unviable means the compiler rejected the mutant by its types: nothing to do.

## 2. Read each surviving mutant

For every `MISSED` line (and every `TIMEOUT` and `UNTESTED`, sections 5 and 6), read the mutant's patch in `diff/` and the code around it, then answer in plain words, for the user:

1. **What behaviour is not pinned down?** Not "line 42 is not covered", but the rule: "nothing says what happens to the ID counter when a create is refused", "nothing says that a completed todo stays completed when the list is refreshed", "nothing says the spinner stops when the answer is an error". Name the input, the situation (the premise) and the part of the state or output that may differ.
2. **Why does no check notice?** One of:
   - **a missing property:** no I/P/F/U/N/X statement speaks about it;
   - **a property too weak:** one speaks about it, but allows both versions (an F that checks "some todo is done" instead of "this todo is done");
   - **a frame too wide:** the footprint names a place the step does not need to change, so a mutant that changes it passes `changes_only`;
   - **a world too small:** the property exists, but the model-check world never reaches the situation (a counter at its end, a third user, a longer sequence): extend the world, add a start, or a boundary test for values it cannot reach;
   - **an unchecked value range:** arithmetic the world cannot reach, a candidate for a Kani lemma (`references/tooling.md`, "Kani in practice");
   - **truly equivalent:** the mutant cannot change anything any caller can observe (see 4).
3. **Which way is intended?** Usually the code is right and the spec is silent. Sometimes the mutant is what the user wanted: never decide that yourself; it is a question for the user, like the catalogue's.

## 3. Propose the property that kills it

For each gap that is not an equivalence, propose the smallest **rule** that tells the original from the mutant, in the spec's own form:

- an **I/P/F** property in a plain sentence with its premise ("F8 – after a refused create, the ID counter is where it was");
- a **frame** (U): narrow the footprint, or name a place that was missing;
- a **coverage statement**: an outcome that must be reached, or an `X…` that rules one out;
- an **N…** or **D…** when the mutant changes what one user learns about another;
- for values the world cannot reach: a boundary test that runs the whole spec at the extreme values, or a Kani lemma on the extracted function.

Then hand it to the `/zdack:spec` flow: show the sentences, wait for the user's approval, add them to `spec.rs` (the hook asks), extend the world or the teeth tests where it fits (`spec_has_teeth`, `frame_has_teeth`, `vacuity_has_teeth`), and confirm that the mutant is now caught (`scripts/verify.sh --mutants --re '<the mutant's name>'`).

**Never** write a test that only kills the mutant without stating a rule (`assert_eq!(f(7), 3)` because a mutant changed `f(7)`): it pins one value, says nothing a human can read in the spec, and the next mutant next to it survives. A unit or boundary test is fine when it runs the spec's properties (`check_step`, `check_commit`) at a value the world cannot reach.

## 4. Equivalent mutants

A mutant is **equivalent** only if no caller can ever observe a difference: for every input, the same results, the same state, the same effects, the same panics (none). Typical cases: `>` → `>=` where the two values can never be equal (say why, by type or by an invariant the spec checks), an early return of what the rest of the function would compute anyway, `with_capacity` sizes. "The tests do not notice" is not a reason; "the spec does not care" is not a reason either: then the spec is silent and the user decides.

Propose each one to the user with its justification in plain words. With their approval, add it to `exclude_re` in `.cargo/mutants.toml` (protected: the hook asks), one entry per line, under its own comment (for a hypothetical `NonEmpty::split`):

```toml
exclude_re = [
  # Equivalent: `len` is never 0 here (NonEmpty), so `>` and `>=` against 0 are the same test.
  '^crates/domain/src/non_empty\.rs:\d+:\d+: replace > with >= in NonEmpty<T>::split$',
]
```

- A TOML literal string (`'…'`), anchored with `^…$`, naming one mutant: the file, the replacement and the function, with `\d+:\d+` for the line and column so a moved line does not stale it.
- `scripts/verify.sh --full` fails on an entry without an `# Equivalent:` comment and on an entry that removes no mutant (stale: the code changed, so the reason must be reviewed again), and prints how many mutants each entry removes. cargo-mutants applies neither `exclude_re` nor `--re` to struct-field deletions (`delete field … from struct … expression`): those cannot be excluded and must be caught.
- Never a glob in `exclude_globs` for a production file, `examine_re`/`examine_globs`, or `#[mutants::skip]` in a core crate: `verify.sh` fails on each, because they hide mutants without a reason.

## 5. Timeouts

A mutant in `timeout.txt` made the tests run past cargo-mutants' limit (five times the unmutated test time, at least 20 seconds). The tests stop at the first failing test (nextest, `--max-fail=1:immediate` in `.cargo/mutants.toml`), so no test failed in that time. That is not a verdict: either it loops forever (a counter that no longer advances) or it is merely slow. `verify.sh --full` counts it as red. Look at the patch: a loop that cannot end is a design question (the core's loops should run over finite data; a loop on a counter gets a bound by construction); a mutant that is only slow (a bigger search, a quadratic path) is a gap like a missed one, because the tests could not tell. Raising `timeout_multiplier` in `.cargo/mutants.toml` is a reviewed change (approval), justified by a measured test time, never a way to get green.

## 6. Untested

`UNTESTED` is a mutant the compiler rejected only for want of a name (`vec!`, `Box`, `std`), even in the copy with `std` linked: it was never run. That is a tool problem (a cargo-mutants replacement this setup cannot build); report it with its log (`log/`), and never count it as rejected by the types.

## 7. Finish

Run `scripts/verify.sh --full`. It must be green: no missed, timed-out or untested mutant, every equivalence justified and live. If the user has not decided every proposal yet, end with a list of open items instead.

## Report

- per core crate: mutants caught, missed, unviable, timeouts, excluded as equivalent, and the run time
- each surviving mutant: what it revealed in plain words, and what closed it (the property and its identifier, the frame, the coverage statement, the boundary test or Kani lemma, or the equivalence with its justification), with the teeth case where there is one
- open items: proposals the user has not decided, with the mutant each one is for
- what each new property is: **guaranteed by types / exhaustively checked (bounded) / symbolically proven / tested**
