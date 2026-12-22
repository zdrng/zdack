<!-- Generated from zdack's rules.md. -->
# Agent rules

zdack project (this repository contains a zdack.toml). Load the `zdack` skill for details. Non-negotiable:
- Business logic lives only in the core crates listed in zdack.toml: no_std, pure, total, no panics.
- Shells (HTTP, DB, UI, bindings) parse input, call the core, render output, execute effects. No decisions.
- Complete mediation: every read and every write goes through the core. Shells never read or change state themselves.
- Decide and commit are atomic by construction: decide gets only &State/&Facts; state changes only by applying events inside the core; a decision is committed only by the transaction it was made in; nothing counts before it is recorded: a commit applies and answers only after its record (journal entry, log line) is written.
- No side effect the spec does not name: every command and event declares its frame (footprint in spec.rs); everything outside it stays unchanged.
- No flow the spec does not name: what one user is told never depends on another user's data (noninterference, N… in spec.rs); every flow that remains is a named declassification (D…) the user approved.
- No behaviour the spec does not decide: no property may be vacuous (each one applies in the model check), every input kind × outcome kind is reached or ruled out by a named X…, and the catalogue's questions about what the spec allows go to the user, never answered by the agent.
- No code the spec does not pin down: every mutant of a core crate is caught by a test or the spec, rejected by its types, or a reviewed equivalence with its reason (verify.sh --full). A surviving mutant becomes a property the user approves (/zdack:gaps), never a test that only kills it.
- A program outside is never believed: what we asked for is Requested<T>, what is shown as fact is Observed<T> (only from its messages), and what we take for granted about it is a named E… with a test against the real program. Say "assumed, tested against <program> <version>", never proven.
- Raw input enters as Untrusted<T> and becomes a domain type only by parsing. Secrets are Secret<T>.
- Invalid states must be unrepresentable: newtypes, enums with data, capabilities, witnesses, typestate.
- spec.rs is the contract. A new property needs no question; changing or removing anything the user approved does (the hook refuses and says how to ask). Ask once, about behaviour: situations and shortest traces, never a diff.
- Only the user switches the mode (`zdack draft`, `zdack promote`). In a draft, record every assumption in assumptions.md and say UNREVIEWED SPECIFICATION in every report.
- Never weaken lints, tests, scripts/verify.sh or the spec to get green. Exceptions only as #[expect(lint, reason = "...")].
- New behaviour: spec first (I/P/F/U/N properties + teeth test, red), then types, logic, checks, shell (green).
- Done means scripts/verify.sh is green. Report what is guaranteed by types, exhaustively checked, symbolically proven, only tested, and unproven.

Without the zdack plugin, read the zdack skill before Rust work and run `scripts/verify.sh` before you say you are done.
