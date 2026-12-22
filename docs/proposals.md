# Proposals (not built)

Five ideas that would extend what zdack checks. Nothing here exists yet. Each says what it would find, what it would cost, and what it could not do.

## 1. Separate agents for spec, code and attack

**Problem.** One agent writes the spec, the code and the tests, so one misunderstanding ends up in all three.

**Proposal.** Three roles. The *spec author* writes `spec.rs` and the teeth. The *implementer* gets the approved spec and cannot write it, not even with a question to the user. The *attacker* starts with a fresh context, sees the goals and the running program but not the reasoning, and returns shrunk failures only.

**Smallest first step.** A `role` in the hook's environment: with `implementer`, every spec change is refused instead of asked. That reuses the comparison that exists.

**Cost and limits.** More tokens per feature. Agents of one model can share a blind spot. Roles are guard rails, not a sandbox.

## 2. Fault simulation for shells

**Problem.** The core is checked for every order of events, the shells only for the usual one.

**Proposal.** Give the shells a simulated disk, network and clock behind the traits they already use for the journal and the log. A seed decides where a write is cut off, an answer is late, the disk is full or two messages swap. After each fault the process restarts, and the restore must accept what is there.

**Smallest first step.** The journal: cut it at every byte of its last line, restore, and require "the entry is there completely or not at all".

**Cost and limits.** Shells must take their I/O as parameters. The simulation shows only the faults it knows; a real disk can do worse.

## 3. Minimalism check

**Problem.** Mutation testing finds behaviour nothing pins down. It does not find code nothing needs.

**Proposal.** Remove one function, branch, field or dependency at a time and run the checks. What can go without a red check is reported: either it is unnecessary, or a property is missing. The user decides which.

**Smallest first step.** Dependencies: drop each one, build, test. It is quick and the answer is clear.

**Cost and limits.** As slow as mutation testing for code. "Nothing turns red" is not proof that nobody needs it.

## 4. Least privilege from a declaration

**Problem.** The core can do nothing, and shows it. A shell can do anything its user can.

**Proposal.** Each shell declares the files, network addresses and programs it uses in `zdack.toml`. From that, zdack generates the sandbox: systemd options, Landlock rules or a container policy. The tests run inside it, so a missing entry is a red test, and a wider one is a question to the user.

**Smallest first step.** `server-shell`: one port, one directory, no programs, as a systemd unit.

**Cost and limits.** Differs per platform; Linux first. It limits what a compromised shell can reach, not what it does there.

## 5. From real bugs to general goals

**Problem.** A bug is fixed in one project, and the next project makes the same mistake.

**Proposal.** After a real bug, `/zdack:learn` asks: which general goal did it break, and which action would have triggered it? The answer is a new goal in the list `spec` proposes, or a new action for the attack, in general words and without the project's data. Accepted ones ship with zdack.

**Smallest first step.** A list in this repository. The two surprises of the `gatekeeper` example are its first entries: a second request while busy, and a name that is already taken.

**Cost and limits.** Someone has to keep the list short, or nobody answers it. It covers what already went wrong somewhere, nothing else.

## Suggested order

2 (journal only), then 5, then 3 (dependencies only). They are small and reuse what exists. 1 and 4 change how people work with zdack and deserve their own decision.
