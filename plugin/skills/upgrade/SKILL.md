---
name: upgrade
description: Bring an existing zdack project up to the installed zdack version by applying the migration notes of every version in between, one change at a time, each ending with scripts/verify.sh green.
disable-model-invocation: true
argument-hint: "[version to stop at]"
---

# zdack: upgrade a project

Stop at: $ARGUMENTS
(If the line above still shows a placeholder, use what the user asked for in their message; with nothing given, upgrade to the installed version.)

`/zdack:new` copies the template once; afterwards the project goes its own way. When zdack changes the template, the rules or its patterns, a project adopts the change here. There is no migration script on purpose: projects diverge too much for one. You migrate the project yourself, guided by Markdown migration notes that say what changed, how to tell whether the project already has it, and how to adopt it in a project that no longer looks like the template.

Read-only until the user accepts the plan.

## 1. Versions

- **Project version:** `version` in the `[zdack]` table of the project's `zdack.toml`:

  ```toml
  [zdack]
  version = "0.3.0"
  ```

  No `[zdack]` table or no `version`: the project is at **0.2.0**, the first published version (versions are recorded from 0.3.0 on). A value that is not `X.Y.Z`: ask the user which zdack version the project follows (the date it was created and `git log -- zdack.toml` help); never guess.
- **Installed version:** `[zdack] version` in the template that ships with zdack, `../../template/zdack.toml` relative to this skill's folder. The session-start hint names it too.
- **The `zdack` command:** run `zdack --version` first. While `zdack` is missing or of another version than the plugin, the hooks refuse shell commands and edits in the project (and may refuse this very command). If it is missing, names another version, or a tool call is refused for that reason, ask the user to install `zdack` at the installed version (the zdack README, "Install") and wait: nothing below can run before.
- Compare numerically, part by part (`0.10.0` is newer than `0.9.0`).
  - **Project newer than installed:** tell the user to update zdack the way they installed it, the plugin and the `zdack` command to the same version (the zdack README, "Install", has the update command per agent), then stop. Change nothing: older notes and rules could undo what the project already has.
  - **Equal:** say the project is up to date. If `migrations/<installed version>.md` exists, say in the same message that a project created or upgraded with an earlier build of this version, published or not, may still lack parts added to its note since, and offer to run that note's checks anyway; if the user accepts, treat the project as the previous release (the "Already there?" checks skip what it has). Otherwise stop.
  - **Older:** continue. A version to stop at (the arguments) must lie between the two.

## 2. Plan

- The migration notes are `migrations/<version>.md` in this skill's folder, one file per zdack version that changed something projects should adopt. A version without a file had nothing to adopt.
- **Pending:** every note newer than the project's version, up to the target. Read each one completely before planning.
- Each note has one section per change, with: what changes and why; **Already there?** (what to look for in the project); **Steps**; **Protected files**; **Done when**.
- For every section, run its "Already there?" check against the project and classify it, with evidence (file:line):
  - **needed** – the project does not have it yet
  - **already there** – the project has it, possibly in its own form
  - **not applicable** – the project lacks what the change is about (e.g. no HTTP shell)
- Before planning, run `zdack verify` (`scripts/verify.sh` through the project's `dev-shell`; while `zdack.toml` names none but the toolchain lives in a dev shell, run `scripts/verify.sh` inside that shell). If it is red, the upgrade cannot tell its own breakage from what was there before: offer `/zdack:verify` first, or stop. One exception: in a project older than 0.3.0 with Kani installed, the old Kani step may fail (in a Nix shell on macOS, a missing `gcc`) or not finish (whole-step harnesses; interrupt it after a few minutes). Every step before it must be green; the three Kani sections of 0.3.0 come first and fix it, and until each of them is done or not applicable, their "verify.sh is green" means every step but Kani. After them the whole script must be green. If the working tree is not clean, ask whether to commit or stash first.
- While the toolchain lives in a dev shell that `zdack.toml` does not name, the stop gate at the end of each turn runs `verify.sh` outside it and stays red (a tool not found) until the dev-shell section of 0.3.0 is applied. Tell the user with the plan that this is expected; when the gate blocks, change nothing and end the turn.
- Present the plan: per version, oldest first, each section with its class, what will change in this project, the protected files it touches (each needs the user's approval when it is edited), and a rough size (S/M/L). Ask whether to start, and whether the user wants one commit per change. The user may decline a section; note that.

## 3. Apply

Oldest version first, sections in the order of the file, **one change at a time**:

1. Re-run the section's "Already there?" check; the previous change may have covered it.
2. Read what the section points to: the template files and the references (`../zdack/references/`). The template shows the target shape; the project's own names, layout and extra code stay. Adapt the change to the project, never copy a template file over a project file. Tools a section needs are the user's to install: name them and ask; never install anything yourself.
3. Make the change in small steps that keep the workspace compiling. Do not mix in features, refactors or other sections.
4. Protected files (the ones the `zdack` skill lists) go through the normal approval flow: tell the user in plain words what changes and why, and let the hook ask. A hook that blocks is not an obstacle to route around.
5. A migration never changes what the spec means on its own. If a section seems to need a spec change, explain which property is added, changed or removed and why, and get approval as in `/zdack:spec`.
6. Run `zdack verify`, and `zdack verify --mutants` if the section changed a core crate and the project has the mutation gate. The section is done when it is green and the section's "Done when" holds. Fix causes as in `/zdack:verify`. **Never weaken a lint, a test, the spec or `verify.sh` to get green**; a change that cannot get green is stopped, undone and reported.
7. If the user wants commits: one commit per section, e.g. `zdack 0.3.0: per-request structured logging`.

## 4. Record the version

Last, when every pending section is done, already there, not applicable or declined by the user: set `[zdack] version` in `zdack.toml` to the version reached (add the `[zdack]` table at the top of the file if it is missing). `zdack.toml` is protected, so this needs approval. Run `zdack verify` once more; commit if the user wants commits.

## 5. Report

- versions: from, to
- per section: done, already there, not applicable or declined, with the files changed
- `scripts/verify.sh` result, using the zdack terms exactly (Kani "symbolically proven" only if it ran)
- open items: declined sections, advice from the notes that the project may still want
