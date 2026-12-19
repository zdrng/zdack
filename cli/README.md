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

`zdack hook` is a port of `hooks/zdack_hooks.py <agent> <event>`: the same decisions, messages and
state files (`ZDACK_DATA`, else the agent's plugin data directory, else `~/.cache/zdack`;
`ZDACK_LOG=<file>` records every payload). The rule set it injects at session start is `rules.md`,
built into the binary. Where it differs, it is stricter:

- A failure of the engine (a panic included) fails closed at pre-tool: the call is denied with
  the reason. So is a payload that cannot be read (a lone surrogate escape, nesting deeper than
  128, `NaN`) inside a zdack project, found from the agent's working directory since the payload
  cannot name it; elsewhere the hook stays silent. At stop the user is told the turn ended
  unchecked; the other events report the failure on stderr (exit code 1, Copilot 0).
- More files are rule files: the dev shell's definition (`flake.nix`, `flake.lock`, `shell.nix`,
  `devbox.json`/`.lock`, `mise.toml`, `.mise.toml`, `.tool-versions`), the tools' configs in any
  directory and with a leading dot (`clippy.toml`, `rustfmt.toml`, `deny.toml`,
  `rust-toolchain`), and every file under a `.cargo/` directory. A new `Cargo.toml` passes
  without approval only if its lints are exactly `[lints] workspace = true`.
- Names are compared as a case-insensitive file system compares them (on macOS `Spec.rs` and
  `ſpec.rs` are `spec.rs`), and a symbolic link counts by its own name and by its target's.
  Whether a path is inside the project is decided by identity, not spelling, so a firmlink or bind
  mount of the project counts. A symbolic link loop resolves like Python's non-strict `resolve()`
  instead of failing.
- The stop gate also runs while an approval is pending (a red tree is then reported to the user
  instead of blocking), says so when `scripts/verify.sh` is missing, and its fingerprint covers
  the web shell's files too (`.ts`, `.json`, `.yaml`, ...). The fingerprint is a plain hash of the
  files' names and contents, not SHA-256 of sizes and times: a state file from the Python engine
  costs one extra verify run.
- Where the Python engine crashes (a dangling `*.rs` link, verify or clippy output that is not
  UTF-8, which skips the gate there), this one goes on.

Development (from the repository root):

```sh
nix develop -c cargo clippy --manifest-path cli/Cargo.toml --all-targets -- -D warnings
nix develop -c cargo test --manifest-path cli/Cargo.toml
nix develop -c cargo build --manifest-path cli/Cargo.toml --release
ZDACK_ENGINE=$PWD/cli/target/release/zdack nix develop -c python3 -m unittest discover -s tests
```
