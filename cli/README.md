# zdack CLI

The `zdack` binary: the hook engine every zdack agent adapter calls, and two commands for you.
Installing it is up to you; the plugin only needs `zdack` on the PATH. Today:
`cargo install --locked --path cli`.

| Command | What it does |
|---|---|
| `zdack hook [--expect-version <v>] <agent> <event>` | The hook engine. Reads the agent's hook payload on stdin and answers in that agent's protocol. Agents: `claude`, `codex`, `copilot`, `gemini`, `vibe`, `opencode`; events: `session-start`, `prompt`, `pre-tool`, `post-tool`, `stop`. Silent outside repositories with a `zdack.toml`. With `--expect-version` (the adapters pass the plugin's version) a binary of another version says so on stderr in a zdack project: pre-tool denies the call in the agent's protocol (exit code 0, since OpenCode reads any other exit code as no objection), the other events go on (exit code 1, Copilot 0), so a version skew never locks the session; outside a zdack project it stays silent. |
| `zdack verify [args]` | Finds the project root (the nearest `zdack.toml` upwards), runs `bash scripts/verify.sh <args>` there, inside the project's `[zdack] dev-shell` if it sets one, and exits with its exit code. |
| `zdack doctor` | A report that installs and changes nothing: the project, its `[zdack] version` against this binary's, the dev shell, and whether each tool `scripts/verify.sh` needs is there (checked inside the dev shell). Like `verify`, it runs the project's dev shell (`nix develop` evaluates the repository's flake), which is code from the repository: run it only in projects you trust. Exit code 1 when something the everyday checks need is missing or wrong; missing `--full` tools (cargo-mutants, cargo-nextest, Kani) are listed but do not count. |
| `zdack --version` | Prints `zdack <version>`. |

`zdack hook` keeps its per-session state in `ZDACK_DATA`, else the agent's plugin data directory,
else `~/.cache/zdack` (`ZDACK_LOG=<file>` records every payload). The rule set it injects at
session start is `rules.md`, built into the binary. How it decides:

- A failure of the engine (a panic included) fails closed at pre-tool: the call is denied with
  the reason. So is a payload that cannot be read (a lone surrogate escape, nesting deeper than
  128, `NaN`) inside a zdack project, found from the agent's working directory since the payload
  cannot name it; elsewhere the hook stays silent. At stop the user is told the turn ended
  unchecked; the other events report the failure on stderr (exit code 1, Copilot 0).
- Changes to `spec.rs` and the rule files need the user's approval: `zdack.toml`,
  `scripts/verify.sh`, the dev shell's definition, the Rust tools' configs (in any directory, also
  with a leading dot), the web shell's configs, `package.json` and `bridge.sh` (the web shell's
  dependencies, the scripts verify.sh runs by name, and the bridge's build), and every file under
  a `.cargo/` or `teeth/` directory; the full list is `RULE_NAMES` in `src/hook.rs`. A
  `Cargo.toml` needs approval when its lints or profiles change; a new one passes only if its
  lints are exactly `[lints] workspace = true`. The hook's own state files are never writable.
- Names are compared as a case-insensitive file system compares them (on macOS `Spec.rs` and
  `ſpec.rs` are `spec.rs`), and a symbolic link counts by its own name and by its target's.
  Whether a path is inside the project is decided by identity, not spelling, so a firmlink or bind
  mount of the project counts. A path that starts with `~` is checked both as written and in the
  home directory, since agents differ in whether they expand it.
- `zdack approve` counts only in the user's prompt, never in text zdack wrote: the stop gate's
  message quotes verify.sh's output, and an agent may feed it back as a prompt.
- The stop gate reruns `scripts/verify.sh --quick` when any file changed since its last green run
  (a hash of names and contents), except under `target`, `.git`, `node_modules`, `build`,
  `.gradle`, `mutants.out*`, `dist`, `test-results` and `playwright-report`. It also runs while an
  approval is pending (a red tree is then reported to the user instead of blocking), and says so
  when `scripts/verify.sh` is missing.

Development (from the repository root):

```sh
nix develop -c cargo clippy --manifest-path cli/Cargo.toml --all-targets -- -D warnings
nix develop -c cargo test --manifest-path cli/Cargo.toml
nix develop -c cargo build --manifest-path cli/Cargo.toml --release
ZDACK_ENGINE=$PWD/cli/target/release/zdack nix develop -c python3 -m unittest discover -s tests
```
