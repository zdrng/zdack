# zdack CLI

The `zdack` binary: the hook engine every zdack agent adapter calls, and two commands for you.
Installing it is up to you; the plugin only needs `zdack` on the PATH. Today:
`cargo install --locked --path cli`.

| Command | What it does |
|---|---|
| `zdack hook [--expect-version <v>] <agent> <event>` | The hook engine. Reads the agent's hook payload on stdin and answers in that agent's protocol. Agents: `claude`, `codex`, `copilot`, `gemini`, `vibe`, `opencode`; events: `session-start`, `prompt`, `pre-tool`, `post-tool`, `stop`. Silent outside repositories with a `zdack.toml`. With `--expect-version` (the adapters pass the plugin's version) a binary of another version refuses every event: a message on stderr, exit code 2. |
| `zdack verify [args]` | Finds the project root (the nearest `zdack.toml` upwards), runs `bash scripts/verify.sh <args>` there, inside the project's `[zdack] dev-shell` if it sets one, and exits with its exit code. |
| `zdack doctor` | Read-only report: the project, its `[zdack] version` against this binary's, the dev shell, and whether each tool `scripts/verify.sh` needs is there (checked inside the dev shell). Installs nothing. Exit code 1 when something the everyday checks need is missing or wrong; missing `--full` tools (cargo-mutants, cargo-nextest, Kani) are listed but do not count. |
| `zdack --version` | Prints `zdack <version>`. |

`zdack hook` behaves exactly like `hooks/zdack_hooks.py <agent> <event>`: the same decisions, the
same messages and the same state files (`ZDACK_DATA`, else the agent's plugin data directory, else
`~/.cache/zdack`; `ZDACK_LOG=<file>` records every payload). The rule set it injects at session
start is `rules.md`, built into the binary.

Development (from the repository root):

```sh
nix develop -c cargo clippy --manifest-path cli/Cargo.toml --all-targets -- -D warnings
nix develop -c cargo test --manifest-path cli/Cargo.toml
nix develop -c cargo build --manifest-path cli/Cargo.toml --release
ZDACK_ENGINE=$PWD/cli/target/release/zdack nix develop -c python3 -m unittest discover -s tests
```
