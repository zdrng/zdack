---
name: incident
description: Use in a zdack project when something went wrong in production (or a user reports a wrong answer) and the request log has the line. Replays the log with the build that wrote it, turns the line into a core test, and follows the verdict to a code fix, a missing property or a documented non-bug.
argument-hint: "<log> [<line> | <what happened>] [--from <journal>]"
---

# zdack: incident – from a log line to a core test

Input: $ARGUMENTS
(If the line above still shows a placeholder, use what the user asked for in their message: a request log, and either a line number or a description of what happened – who, roughly when, what they were told.)

The core is pure and the request log holds, for every request that reached it, what it received and what it answered, as data. So any production request can be reproduced exactly, as a test, with the same core. This skill does that and then answers one question: **was it a bug, and if so, in the code or in the spec?**

Read the `zdack` skill first if it is not loaded, and `references/operations.md`, sections 3, 6 and 7. This covers the server core; the app core has no event log yet.

## 0. The project has replay?

The template's shell has `server-shell replay <log> [--from <journal>] [--emit-test <line>]` and `crates/server-core/src/incident.rs` with its helpers. A project that diverged may name them differently: look for its replay command and its incident tests. If it has neither, stop: there is nothing reliable to reproduce from. Say so, and point to `/zdack:upgrade` (0.3.0, "A replayable request log and `server-shell replay`").

## 1. Find the line

- With a line number: use it. Lines count from 1, like an editor's.
- With a description: search the log for it (`input.actor`, `input.key`, the command or query, `logged_at_ms`, the `outcome`). Show the user the candidate lines with their numbers and **ask which one** if more than one fits. Never pick one silently: the wrong line gives a confident, wrong verdict.
- A line with `"record":"refused"` was refused at the border: nothing reached the core, there is nothing to replay. The question is then about the shell's parsing or authentication, which is unproven: read the shell's code for that route, and report it as such.
- A log rotated since the service started needs the journal copy taken when it began: `--from <journal>`. Without it, replay starts from an empty state and the first line that depended on older state stops it.

## 2. Use the build that wrote it

Every line has a `git_sha`. Only that core decides the same way.

- `git_sha` is the current `HEAD` (short sha): build here, with `GIT_SHA=$(git rev-parse --short HEAD)`.
- Another sha: do not check it out in the working tree. Use a worktree:
  ```
  git worktree add target/incident/<sha> <sha>
  (cd target/incident/<sha> && GIT_SHA=<sha> cargo build --release -p server-shell)
  ```
  and run that binary. Remove the worktree at the end (`git worktree remove target/incident/<sha>`).
- `dev`: the build had no `GIT_SHA`, so the log does not say which code ran. Say so. Replay with a `dev` build only if the user confirms which commit was deployed; otherwise every conclusion below is conditional.

## 3. Replay, then emit

1. **Replay the whole log first** (`replay <log> [--from <journal>]`, no `--emit-test`). It must say "every line as logged".
   - It stops with **"decides differently than logged"** on the same build: the core is deterministic, so this is not a core bug. The log was changed, the line was written for a request other than the one committed (a shell bug: the record must be the commit's own), or the start state is wrong (a missing `--from`). Report it; do not emit tests from a log that does not replay.
   - It stops at an unreadable line: a torn or edited log. Report the line.
2. **Emit the test:** `replay <log> [--from <journal>] --emit-test <line>`. It prints a test with: the accepted requests before the line (as `state_after`), the line's request or read, `spec::check_step` (or the read's judgement) on that step, and the outcome the log records.

## 4. Bring it into the current code, without personal data

Paste the test at the end of `incident.rs` in the current working tree (not the worktree).

- **Personal data.** The log holds user IDs, titles and log messages (`operations.md`, section 3); a test is committed and shared. Replace every title and message with a neutral one that parses the same way and has the same length class (`title("t1")`, …), Keep the template's numeric user IDs, todo IDs and keys (opaque numbers); where a project's IDs identify people (an email, a name), replace them consistently, the same person by the same stand-in. Run the emitted test once with the original values and once with the neutral ones: both must give the same verdict. If they differ, the content matters: keep a minimal neutral value that reproduces it, and tell the user why.
- **Older build.** If the line came from another sha and the test no longer compiles (a renamed type, a new field), adapt only the spelling: the same history, the same request, the same logged outcome. Say what you changed. If the request can no longer be expressed at all, the API changed in a way that matters: report it.
- **Shrink the history.** `state_after` may hold hundreds of requests. Remove the ones the verdict does not depend on, one group at a time, rerunning after each: the test must give the same verdict with the smaller history. A test of three requests is one a person can read.
- Rename it after what happened, in plain words: `incident_2026_12_09_bob_cannot_complete_alices_todo`, and replace the doc comment with what was reported, the log line and the build (sha), and the verdict below.

## 5. Read the verdict

Run `cargo test -p server-core incident` (or the single test by name). Then, at the current `HEAD`:

| Result | What it means | What happens next |
|---|---|---|
| **`check_step` fails** | The code breaks the spec: the spec forbids what happened | A code bug. Fix the core, never the spec (the `/zdack:feature` rules: change logic and types, keep the property). The test stays as a regression test |
| **Green, and the logged outcome is what the user expected** | Not a bug: the core did what the spec says | Name the property that requires it in the test's comment ("P3 requires this refusal") and report it. The answer for the person who reported it is that sentence |
| **Green, but the logged outcome was wrong** | The spec allows it: a property is missing or too weak | The incident is the first example for `/zdack:spec`: propose the property in plain words, with this test as its example. Do not change the expected outcome before the user approved the property |
| **Only the outcome assertion fails** (the spec holds) | The current code decides differently than the build that wrote the line | Something changed since. Find the commit (`git log` on the core, or bisect with the test). Ask the user which outcome is right; if the new one, set it in the test and name the commit that fixed it; if the old one, the change was a regression the spec missed: continue as "green, but wrong" |

**Never** decide yourself that an outcome was intended or wrong. That is the user's (or the reporter's) call, put to them as a yes/no question with the line, the request and the outcome in plain words, like the catalogue's questions.

## 6. Finish

- `scripts/verify.sh` green, with the incident test in it. A red incident test is only acceptable while it is the red check of an approved `/zdack:spec` or a code fix in progress, and then the report says so.
- Remove the worktree.
- Never commit the log, the journal, or values from them other than the neutral ones.

## Report

- the line (number, build, what it claims: requester, request, outcome), and how it was found
- whether the whole log replayed as logged; if not, where it stopped and why
- what was changed in the emitted test (neutral values, adapted spelling, shrunk history) and that the verdict did not change
- the verdict, in plain words, and what was done: the code fix with the property it now satisfies, the proposed property (approved or open), the property that explains it, or the commit that changed it
- what is now guaranteed: **guaranteed by types / exhaustively checked (bounded) / symbolically proven / tested** – an incident test alone is **tested**; the property it led to is what generalizes it
