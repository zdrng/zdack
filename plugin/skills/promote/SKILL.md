---
name: promote
description: Use in a zdack project in draft mode when the user wants to finish, review or release the draft. Runs the full checks, then gives the user one review page of the assumptions made, as concrete situations with a suggested answer, and turns the answers into the approved specification.
---

# zdack: from draft to approved specification

A draft (`mode = "draft"` in `zdack.toml`) moved fast because nobody approved its specification. This step replaces many small approvals with **one** review. The user decides about behaviour; they never have to read `spec.rs`.

Only the user ends a draft, with the message `zdack promote`. Never edit `mode` yourself.

## 1. Check everything first

1. Run `scripts/verify.sh --full` (or `zdack verify --full`). In a draft it runs every check, including those a draft leaves out (noninterference, Kani, mutation testing), and then ends with **exit code 3**: everything passed and only the review is missing. Any other failure: fix its cause first (`/zdack:verify`, `/zdack:gaps`), so that the user reviews behaviour that holds.
2. If a tool is missing (Kani, cargo-mutants), say so on the review page: what was not checked is not claimed.
3. Run `zdack spec check`. It lists everything not approved yet, and marks what `assumptions.md` does not mention: every entry marked `[not in assumptions.md]` is an assumption nobody wrote down. Read it and add it.
4. Run the catalogue of every core: `cargo test --release -p <core> catalogue -- --nocapture`, and collect its open questions.

## 2. One page, riskiest first

Merge the assumptions, the open questions and the marked entries into one list without duplicates. Order it by what a wrong answer costs:

1. data lost, money, something that cannot be undone, someone seeing what is not theirs (every `D…`)
2. something the user would be told that is not true, or not told at all
3. what happens on a retry, on a conflict, at a limit
4. convenience

Each entry is a situation with a suggested answer, answerable with a number and one word:

> **1. Two people edit the same item at the same time.** The second save wins, the first is lost without a message. *Suggestion: keep it for now.* (Alternative: the second person is told and decides.)

- No identifiers, no code, no diff in the question; the identifier may follow in brackets.
- Add the shortest trace when the catalogue or a test prints one, as steps a person takes.
- Combine what one answer decides. If the page is longer than about 15 entries, put the rest under "I would keep all of these", one line each.
- Say at the end what was checked and what was not.
- Say how to answer: "If you agree with every suggestion, send `zdack promote`. Otherwise tell me the numbers to change."

Then end the turn and wait. Never answer an entry yourself.

## 3. The answers

- **Every suggestion accepted:** the user sends `zdack promote`. zdack records the whole specification as approved and ends the draft.
- **Some changed:** put the answers into `spec.rs` (a property, a `D…`, an `X…`, a note in `INTENDED` with the user's words), change the code, run `scripts/verify.sh --full` again, and show only what changed, as situations. Then the user sends `zdack promote`.

Afterwards delete the decided entries from `assumptions.md` (the file itself when it is empty), run `scripts/verify.sh --full` once more, now without exit code 3, and report. From here on, changing anything approved asks the user.

## Report

- how many decisions, and which ones differ from what the draft did
- what is guaranteed by types, exhaustively checked, symbolically proven, only tested, unproven
