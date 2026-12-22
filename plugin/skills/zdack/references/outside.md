# Programs outside

For every program the project does not control: a daemon, a payment provider, another API, a device. The template's example is `gate-core` (core), `gate-shell` (shell) and `gatekeeper` (the program, with two surprises built in). A project without such a program deletes the three crates.

Design mistakes here are wrong assumptions, and nobody can list the assumptions they do not know they make. So they are not asked for. They are found: by a hostile model, and by attacking the real program.

## 1. General goals

Propose these for every app, each as a situation, and drop one only when the user says so:

| Goal | Situation to ask about |
|---|---|
| What the screen shows is true | "The program changed something by itself. Does the screen show the old state, the new one, or that it does not know?" |
| Deleted means no longer in effect | "You delete a rule. A copy under another name still allows the connection. Is that acceptable?" |
| Nothing fails silently | "A connection is refused while another question is open. Do you want to hear of it?" |
| Nothing permanent without permission | "The program stores a rule you did not ask for. Keep it, or show it?" |

They are judged at what the user can observe (is the connection allowed now?), never at our own state.

## 2. Asked is not done: `Requested<T>` and `Observed<T>`

- `Observed<T>` has one constructor: a message of the program, parsed. State shown as fact takes only `Observed`.
- `Requested<T>` is what we asked for. Nothing converts it into an `Observed`.
- After a command, forget what it can have changed, and read. Until the answer is there the screen says that it does not know.

## 3. The hostile world

In the model check the program may do everything its interface allows, at any time: rename, drop, reorder, invent, stay silent. The inputs of the world are its messages, independent of what we sent. When a property fails there, either handle the case or, if no code could, add an `E…`.

## 4. `E…`: assumed, tested, never proven

An `E…` is one entry of `ASSUMED` in `spec.rs`: the sentence, the program, its version and the test that is its evidence. You find and maintain them; ask the user only when one changes what they experience.

- The evidence is a test against the real program that also compares its version. Documentation and source code are not evidence.
- `scripts/verify.sh` lists every `E…`. `--full` fails when a test did not run and pass. A program that cannot run on the build machine needs a machine or VM where it can; mark its tests `#[ignore = "needs <program>"]`, `--full` runs them anyway.
- A new version of the program: the tests fail until they were run against it and the version is changed.
- Report: "assumed, tested against <program> <version>". Never "proven".

## 5. Drift at runtime

Compare every report with what was asked for. A difference is a `Drift`: it stays on the screen with both sides. The fallback is the safe state: unknown, never "allowed".

## 6. The attack

`testkit::attack` runs random actions against the real program, judges after each one, shrinks a failure until no action can be left out, and names the seed that repeats it. See `crates/gatekeeper/tests/attack.rs`.

- **Actions** are what people do, plus what happens outside. Few names, so that they clash.
- **The judge** knows the general goals and looks at the program's real behaviour, not at its lists.
- **Red first.** Write the naive client, straight from the documentation, and let the attack find what is wrong with it. An attack that finds nothing there is not worth running on the real one.
- Each finding becomes handled behaviour, or an `E…` with the user's word when it changes what they experience.

**Limits.** The attack finds only what its actions trigger and its judge can observe. Timing, load and restarts are not covered unless an action does them. A goal nobody stated stays unfound.
