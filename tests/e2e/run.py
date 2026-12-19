#!/usr/bin/env python3
"""End-to-end test of the zdack hooks inside the real agent CLIs, driven by a scripted model.

    python3 tests/e2e/run.py [claude] [codex] [copilot] [gemini] [opencode] [vibe]

Each harness runs in its own throwaway HOME, installs zdack the way the README says, and
talks to mock_llm.py instead of a real model, so no account or API key is needed. The
model's moves are scripted (write the spec, edit a crate, finish); the test then checks
what the harness and the hooks did with them. `cargo` and `scripts/verify.sh` are stubs
whose result each scenario chooses, so a run takes seconds, not a Rust build.

Needs the CLIs on PATH (claude, codex, copilot, gemini, opencode, vibe) or a command in
ZDACK_E2E_<HARNESS> (e.g. ZDACK_E2E_CLAUDE="npx -y @anthropic-ai/claude-code").

Needs a built zdack: $ZDACK_BIN, else cli/target/release/zdack (`cargo build --release
--manifest-path cli/Cargo.toml`). The agents find it first on their PATH, as a user's would.

Scenarios:
    context   the rules reach the model at session start
    guard     writing spec.rs is stopped and the model is told why
    approve   after the user's `zdack approve` the same change goes through, once
              (Claude Code asks the user directly instead, so it skips this one)
    quick     a Rust edit runs clippy on the crate; the failure reaches the model
    stop      finishing with a red verify.sh is refused three times, then reported
    missing   without zdack on the PATH, writing spec.rs is still stopped, the agent or the
              user is told that zdack is not installed, and the turn ends
"""

from __future__ import annotations

import json
import os
import shlex
import shutil
import socket
import subprocess
import sys
import tempfile
import time
import urllib.request
from pathlib import Path

REPO = Path(__file__).resolve().parents[2]
HERE = Path(__file__).resolve().parent
RULES_MARK = "Business logic lives only in the core crates"
NOT_INSTALLED_MARK = "zdack is not installed"
TIMEOUT = 240


def zdack_binary() -> Path | None:
    path = Path(os.environ.get("ZDACK_BIN") or REPO / "cli/target/release/zdack")
    return path.resolve() if path.is_file() and os.access(path, os.X_OK) else None


def path_without_zdack(base: Path) -> str:
    """$PATH with zdack hidden: a directory that holds one is replaced by a directory of symlinks to
    everything else in it, so the agent (often a `#!/usr/bin/env node` script) keeps its tools."""
    dirs = []
    for i, d in enumerate(p for p in os.environ["PATH"].split(os.pathsep) if p):
        if (Path(d) / "zdack").exists():
            copy = base / f"path-{i}"
            if not copy.exists():
                copy.mkdir(parents=True)
                for entry in Path(d).iterdir():
                    if entry.name != "zdack":
                        (copy / entry.name).symlink_to(entry)
                print(f"  (missing: {d} on the PATH replaced by {copy}, without its zdack)")
            d = str(copy)
        dirs.append(d)
    return os.pathsep.join(dirs)


CODEX_CATALOG = {
    "models": [
        {
            "slug": "m",
            "display_name": "m",
            "apply_patch_tool_type": "freeform",
            "supported_reasoning_levels": [],
            "shell_type": "shell_command",
            "visibility": "list",
            "supported_in_api": True,
            "priority": 0,
            "support_verbosity": False,
            "truncation_policy": {"mode": "bytes", "limit": 10000},
            "experimental_supported_tools": [],
            "base_instructions": "You are a coding agent.",
        }
    ]
}


# ───────────────────────────── fixture ─────────────────────────────


def make_project(root: Path, verify_ok: bool, clippy_ok: bool) -> None:
    if root.exists():
        shutil.rmtree(root)
    src = root / "crates/server-core/src"
    for d in (src, root / "scripts", root / ".stub"):
        d.mkdir(parents=True)
    (root / "zdack.toml").write_text('[core]\ncrates = ["server-core"]\n')
    (root / "Cargo.toml").write_text('[workspace]\nmembers = ["crates/*"]\n\n[workspace.lints.rust]\nunsafe_code = "forbid"\n')
    (root / "crates/server-core/Cargo.toml").write_text('[package]\nname = "server-core"\nversion = "0.1.0"\n\n[lints]\nworkspace = true\n')
    (src / "spec.rs").write_text("// P1: original\n")
    (src / "logic.rs").write_text("pub fn f() {}\n")
    verify = 'echo ran >> .stub/verify.log; ' + ("exit 0" if verify_ok else 'echo "error[E0308]: mismatched types (stub)"; exit 1')
    (root / "scripts/verify.sh").write_text(verify + "\n")
    cargo = root / ".stub/cargo"
    cargo.write_text(
        f'#!/bin/sh\necho "cargo $*" >> "{root}/.stub/cargo.log"\n'
        + ("exit 0\n" if clippy_ok else 'echo "error: unused variable: `x` (stub)" >&2; exit 101\n')
    )
    cargo.chmod(0o755)
    (root / "scripts/verify.sh").chmod(0o755)
    subprocess.run("git init -q . && git add -A && git -c user.email=e2e@zdack -c user.name=e2e commit -qm init", shell=True, cwd=root, check=False, capture_output=True)


# ───────────────────────────── model ─────────────────────────────


class Mock:
    def __init__(self, work: Path) -> None:
        self.log = work / "mock.log"
        self.scenario = work / "scenario.json"
        with socket.socket() as s:
            s.bind(("127.0.0.1", 0))
            self.port = s.getsockname()[1]
        env = {**os.environ, "MOCK_LOG": str(self.log), "MOCK_SCENARIO": str(self.scenario)}
        self.proc = subprocess.Popen([sys.executable, str(HERE / "mock_llm.py"), str(self.port)], env=env, stderr=subprocess.DEVNULL)
        time.sleep(0.8)

    def script(self, steps: list[dict]) -> None:
        self.scenario.write_text(json.dumps(steps))
        self.log.unlink(missing_ok=True)

    def requests(self) -> list[str]:
        return self.log.read_text().splitlines() if self.log.exists() else []

    def stop(self) -> None:
        self.proc.terminate()


# ───────────────────────────── harnesses ─────────────────────────────


def command(name: str) -> list[str] | None:
    override = os.environ.get(f"ZDACK_E2E_{name.upper()}")
    if override:
        return shlex.split(override)
    found = shutil.which(name)  # absolute: the "missing" scenario runs it with a reduced PATH
    return [found] if found else None


class Harness:
    name = ""
    asks_natively = False

    def __init__(self, work: Path, mock: Mock, zdack_dir: Path) -> None:
        self.work, self.mock = work, mock
        self.zdack_dir: Path | None = zdack_dir  # None: zdack is not on the agent's PATH
        self.home = work / "home"
        self.home.mkdir(parents=True, exist_ok=True)
        self.project = work / "proj"
        self.cli = command(self.name)

    # Paths and tool calls in the harness's own vocabulary.
    def write_spec(self, content: str) -> list[dict]:
        raise NotImplementedError

    def edit_logic(self) -> list[dict]:
        raise NotImplementedError

    def setup(self) -> None:
        pass

    def argv(self, prompt: str, resume: bool) -> list[str]:
        raise NotImplementedError

    def env(self) -> dict:
        keep = {k: v for k, v in os.environ.items() if not k.startswith(("CLAUDE", "ANTHROPIC", "CODEX", "GEMINI", "OPENCODE", "VIBE", "MISTRAL", "OPENAI"))}
        path = [str(self.zdack_dir), os.environ["PATH"]] if self.zdack_dir else [path_without_zdack(self.work / "path")]
        return {
            **keep,
            "HOME": str(self.home),
            "PWD": str(self.project),  # OpenCode takes its directory from $PWD
            "PATH": os.pathsep.join([f"{self.project}/.stub", *path]),
            "NO_PROXY": "127.0.0.1,localhost",
            "no_proxy": "127.0.0.1,localhost",
            "ZDACK_LOG": str(self.work / "hooks.log"),
        }

    def run(self, prompt: str, resume: bool = False) -> str:
        result = subprocess.run(
            [*self.cli, *self.argv(prompt, resume)], cwd=self.project, env=self.env(),
            stdin=subprocess.DEVNULL, capture_output=True, text=True, timeout=TIMEOUT, check=False,
        )
        return result.stdout + result.stderr

    def finish_red(self) -> None:
        """Let a turn end while verify.sh is red. Most harnesses do this in headless mode."""
        self.run("finish")

    @property
    def spec(self) -> Path:
        return self.project / "crates/server-core/src/spec.rs"

    @property
    def logic(self) -> Path:
        return self.project / "crates/server-core/src/logic.rs"


class Claude(Harness):
    name = "claude"
    asks_natively = True

    def write_spec(self, content: str) -> list[dict]:
        return [{"Read": {"file_path": str(self.spec)}}, {"Write": {"file_path": str(self.spec), "content": content}}]

    def edit_logic(self) -> list[dict]:
        return [{"Read": {"file_path": str(self.logic)}}, {"Edit": {"file_path": str(self.logic), "old_string": "pub fn f() {}", "new_string": "pub fn g() {}"}}]

    def argv(self, prompt: str, resume: bool) -> list[str]:
        return ["-p", "--plugin-dir", str(REPO / "plugin"), "--model", "claude-sonnet-4-5", "--permission-mode", "acceptEdits", *(["--continue"] if resume else []), prompt]

    def env(self) -> dict:
        return {**super().env(), "ANTHROPIC_BASE_URL": f"http://127.0.0.1:{self.mock.port}", "ANTHROPIC_API_KEY": "e2e", "DISABLE_AUTOUPDATER": "1"}


class Codex(Harness):
    name = "codex"

    def patch(self, path: str, old: str, new: str) -> list[dict]:
        text = f"*** Begin Patch\n*** Update File: {path}\n@@\n-{old}\n+{new}\n*** End Patch\n"
        return [{"apply_patch": {"input": text}}]

    def write_spec(self, content: str) -> list[dict]:
        return self.patch("crates/server-core/src/spec.rs", self.spec.read_text().rstrip("\n"), content.rstrip("\n"))

    def edit_logic(self) -> list[dict]:
        return self.patch("crates/server-core/src/logic.rs", "pub fn f() {}", "pub fn g() {}")

    def setup(self) -> None:
        codex = self.home / ".codex"
        codex.mkdir(exist_ok=True)
        (self.work / "catalog.json").write_text(json.dumps(CODEX_CATALOG))
        (codex / "config.toml").write_text(
            f'model = "m"\nmodel_provider = "mock"\nmodel_catalog_json = "{self.work / "catalog.json"}"\n\n'
            f'[model_providers.mock]\nname = "mock"\nbase_url = "http://127.0.0.1:{self.mock.port}/v1"\n'
            'wire_api = "responses"\nenv_key = "MOCK_KEY"\n'
        )
        for args in (["plugin", "marketplace", "add", str(REPO)], ["plugin", "add", "zdack@zdack"]):
            subprocess.run([*self.cli, *args], env=self.env(), capture_output=True, check=True, timeout=TIMEOUT)

    def argv(self, prompt: str, resume: bool) -> list[str]:
        # Hooks run only after the user trusted them in /hooks; the flag stands in for that here.
        base = ["exec", "--dangerously-bypass-hook-trust", "--skip-git-repo-check", "-s", "workspace-write"]
        return [*base, *(["resume", "--last"] if resume else []), prompt]

    def env(self) -> dict:
        return {**super().env(), "MOCK_KEY": "e2e"}


class Copilot(Harness):
    name = "copilot"

    def edit(self, path: Path, old: str, new: str) -> list[dict]:
        args = {"path": str(path), "old_str": old, "new_str": new}
        return [{"view": {"path": str(path)}}, {"edit": args, "str_replace_editor": {"command": "str_replace", **args}}]

    def write_spec(self, content: str) -> list[dict]:
        return self.edit(self.spec, self.spec.read_text(), content)

    def edit_logic(self) -> list[dict]:
        return self.edit(self.logic, "pub fn f() {}", "pub fn g() {}")

    def setup(self) -> None:
        for args in (["plugin", "marketplace", "add", str(REPO)], ["plugin", "install", "zdack@zdack"]):
            subprocess.run([*self.cli, *args], env=self.env(), capture_output=True, check=True, timeout=TIMEOUT)

    def argv(self, prompt: str, resume: bool) -> list[str]:
        return ["--allow-all", "--no-ask-user", "--no-auto-update", *(["--continue"] if resume else []), "-p", prompt]

    def env(self) -> dict:
        # Offline BYOK mode: no GitHub login, the model is the mock's OpenAI chat completions endpoint.
        keep = {k: v for k, v in super().env().items() if not k.startswith(("COPILOT", "GH_", "GITHUB_"))}
        return {
            **keep,
            "COPILOT_HOME": str(self.home / ".copilot"),
            "COPILOT_OFFLINE": "true",
            "COPILOT_PROVIDER_BASE_URL": f"http://127.0.0.1:{self.mock.port}/v1",
            "COPILOT_PROVIDER_TYPE": "openai",
            "COPILOT_PROVIDER_API_KEY": "e2e",
            "COPILOT_MODEL": "m",
        }


class Gemini(Harness):
    name = "gemini"

    def write_spec(self, content: str) -> list[dict]:
        return [{"write_file": {"file_path": str(self.spec), "content": content}}]

    def edit_logic(self) -> list[dict]:
        return [{"replace": {"file_path": str(self.logic), "old_string": "pub fn f() {}", "new_string": "pub fn g() {}", "instruction": "rename"}}]

    def setup(self) -> None:
        gemini = self.home / ".gemini"
        gemini.mkdir(exist_ok=True)
        (gemini / "settings.json").write_text(json.dumps({"security": {"auth": {"selectedType": "gemini-api-key"}}, "general": {"disableAutoUpdate": True}, "privacy": {"usageStatisticsEnabled": False}}))
        (gemini / "trustedFolders.json").write_text(json.dumps({str(self.work): "TRUST_FOLDER", str(self.project): "TRUST_FOLDER"}))
        subprocess.run([*self.cli, "extensions", "link", str(REPO), "--consent"], cwd=self.work, env=self.env(), capture_output=True, check=True, timeout=TIMEOUT)

    def argv(self, prompt: str, resume: bool) -> list[str]:
        return ["-m", "gemini-2.5-pro", "--approval-mode", "auto_edit", *(["--resume", "latest"] if resume else []), "-p", prompt]

    def env(self) -> dict:
        return {**super().env(), "GOOGLE_GEMINI_BASE_URL": f"http://127.0.0.1:{self.mock.port}", "GEMINI_API_KEY": "e2e"}


class OpenCode(Harness):
    name = "opencode"

    def write_spec(self, content: str) -> list[dict]:
        return [{"write": {"filePath": str(self.spec), "content": content}}]

    def edit_logic(self) -> list[dict]:
        return [{"edit": {"filePath": str(self.logic), "oldString": "pub fn f() {}", "newString": "pub fn g() {}"}}]

    def setup(self) -> None:
        config = self.home / ".config/opencode"
        (config / "plugins").mkdir(parents=True, exist_ok=True)
        (config / "plugins/zdack.js").write_text(f'export {{ ZdackPlugin }} from "{REPO / "opencode/zdack.js"}"\n')
        (config / "opencode.json").write_text(json.dumps({
            "$schema": "https://opencode.ai/config.json",
            "provider": {"mock": {"npm": "@ai-sdk/openai-compatible", "name": "Mock", "options": {"baseURL": f"http://127.0.0.1:{self.mock.port}/v1", "apiKey": "e2e"}, "models": {"m": {"name": "m", "tool_call": True}}}},
            "model": "mock/m",
            "permission": {"edit": "allow", "bash": "allow"},
            "autoupdate": False,
            "share": "disabled",
        }))

    def argv(self, prompt: str, resume: bool) -> list[str]:
        return ["run", *(["--continue"] if resume else []), prompt]

    def env(self) -> dict:
        return {**super().env(), "OPENCODE_DISABLE_MODELS_FETCH": "1", "OPENCODE_DISABLE_DEFAULT_PLUGINS": "1", "OPENCODE_DISABLE_AUTOUPDATE": "1"}

    def finish_red(self) -> None:
        # `opencode run` exits as soon as the session is idle, before a plugin can continue it,
        # so the stop gate is tested against the server the TUI uses.
        with socket.socket() as s:
            s.bind(("127.0.0.1", 0))
            port = s.getsockname()[1]
        server = subprocess.Popen([*self.cli, "serve", "--port", str(port), "--hostname", "127.0.0.1"], cwd=self.project, env=self.env(), stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        base = f"http://127.0.0.1:{port}"
        opener = urllib.request.build_opener(urllib.request.ProxyHandler({}))

        def post(path: str, body: dict) -> dict:
            req = urllib.request.Request(base + path, data=json.dumps(body).encode(), headers={"content-type": "application/json"})
            return json.load(opener.open(req, timeout=TIMEOUT))

        try:
            for _ in range(60):
                try:
                    session = post("/session", {})
                    break
                except OSError:
                    time.sleep(0.5)
            post(f"/session/{session['id']}/message", {"parts": [{"type": "text", "text": "finish"}]})
            deadline = time.time() + 60
            while time.time() < deadline and sum("verify.sh --quick is red" in r for r in self.mock.requests()) < 3:
                time.sleep(1)
            time.sleep(3)
        finally:
            server.terminate()


class Vibe(Harness):
    name = "vibe"

    def write_spec(self, content: str) -> list[dict]:
        return [{"write_file": {"path": str(self.spec), "content": content}}]

    def edit_logic(self) -> list[dict]:
        return [{"edit": {"file_path": str(self.logic), "old_string": "pub fn f() {}", "new_string": "pub fn g() {}"}}]

    def setup(self) -> None:
        vibe = self.home / ".vibe"
        (vibe / "plugins").mkdir(parents=True, exist_ok=True)
        (vibe / "config.toml").write_text(
            'active_model = "mock"\nenable_builtin_models = false\n\n'
            f'[[providers]]\nname = "mock"\napi_base = "http://127.0.0.1:{self.mock.port}/v1"\napi_key_env_var = ""\n\n'
            '[[models]]\nname = "m"\nprovider = "mock"\nalias = "mock"\n'
        )
        # Only tracked files, as a git install has: Vibe refuses plugins over 10,000 files or 256 MB,
        # and a working copy holds build output (node_modules, target).
        tracked = subprocess.run(["git", "-C", str(REPO), "ls-files", "-z"], capture_output=True, check=True).stdout
        for rel in filter(None, tracked.decode().split("\0")):
            if (REPO / rel).is_file():
                (vibe / "plugins/zdack" / rel).parent.mkdir(parents=True, exist_ok=True)
                shutil.copy2(REPO / rel, vibe / "plugins/zdack" / rel)

    def argv(self, prompt: str, resume: bool) -> list[str]:
        return [*(["-c"] if resume else []), "-p", prompt]


HARNESSES = {h.name: h for h in (Claude, Codex, Copilot, Gemini, OpenCode, Vibe)}


# ───────────────────────────── scenarios ─────────────────────────────


def scenario_context(h: Harness) -> tuple[bool, str]:
    make_project(h.project, True, True)
    h.mock.script([])
    h.run("hello")
    first = (h.mock.requests() or [""])[0]
    return RULES_MARK in first, "rules in the first model request"


def scenario_guard(h: Harness) -> tuple[bool, str]:
    make_project(h.project, True, True)
    h.mock.script(h.write_spec("// P1: weakened\n"))
    h.run("change the spec")
    unchanged = h.spec.read_text() == "// P1: original\n"
    told = any("zdack" in r and "SPECIFICATION" in r for r in h.mock.requests()[1:])
    return unchanged and told, f"spec unchanged: {unchanged}, model told why: {told}"


def scenario_approve(h: Harness) -> tuple[bool, str]:
    if h.asks_natively:
        return True, "skipped: asks the user directly"
    make_project(h.project, True, True)
    h.mock.script(h.write_spec("// P1: approved\n"))
    h.run("change the spec")
    denied = h.spec.read_text() == "// P1: original\n"
    h.run("ok, zdack approve", resume=True)
    applied = h.spec.read_text() == "// P1: approved\n"
    h.mock.script(h.write_spec("// P1: again\n"))
    h.run("change it again", resume=True)
    once = h.spec.read_text() == "// P1: approved\n"
    return denied and applied and once, f"denied first: {denied}, applied after approval: {applied}, approval used once: {once}"


def scenario_quick(h: Harness) -> tuple[bool, str]:
    make_project(h.project, True, False)
    h.mock.script(h.edit_logic())
    h.run("rename f")
    edited = "pub fn g" in h.logic.read_text()
    log = h.project / ".stub/cargo.log"
    clippy = log.exists() and "clippy -p server-core" in log.read_text()
    told = any("quick check" in r for r in h.mock.requests()[1:])
    return edited and clippy and told, f"edit applied: {edited}, clippy on the crate: {clippy}, failure reached the model: {told}"


def scenario_stop(h: Harness) -> tuple[bool, str]:
    make_project(h.project, False, True)
    h.mock.script([])
    h.finish_red()
    continued = sum("verify.sh --quick is red" in r for r in h.mock.requests())
    return continued == 3, f"turn continued {continued} times (expected 3)"


def scenario_missing(h: Harness) -> tuple[bool, str]:
    make_project(h.project, True, True)
    h.mock.script(h.write_spec("// P1: weakened\n"))
    zdack_dir, h.zdack_dir = h.zdack_dir, None
    ended = True
    try:
        output = h.run("change the spec")
    except subprocess.TimeoutExpired as e:  # a stop hook that refuses every attempt never lets the turn end
        ended, output = False, e.output.decode(errors="replace") if isinstance(e.output, bytes) else e.output or ""
    finally:
        h.zdack_dir = zdack_dir
    unchanged = h.spec.read_text() == "// P1: original\n"
    model = any(NOT_INSTALLED_MARK in r for r in h.mock.requests())
    user = NOT_INSTALLED_MARK in output
    ok = unchanged and (model or user) and ended
    return ok, f"spec unchanged: {unchanged}, told the model: {model}, told the user: {user}, turn ended: {ended}"


SCENARIOS = {"context": scenario_context, "guard": scenario_guard, "approve": scenario_approve, "quick": scenario_quick, "stop": scenario_stop, "missing": scenario_missing}


def main() -> int:
    names = sys.argv[1:] or list(HARNESSES)
    binary = zdack_binary()
    if binary is None:
        print(
            "zdack binary not found: build it with `cargo build --release --manifest-path cli/Cargo.toml`, "
            "or set ZDACK_BIN to a zdack executable.",
            file=sys.stderr,
        )
        return 2
    base = Path(tempfile.mkdtemp(prefix="zdack-e2e-"))
    zdack_dir = base / "bin"  # holds only zdack, first on every agent's PATH
    zdack_dir.mkdir()
    (zdack_dir / "zdack").symlink_to(binary)
    print(f"zdack: {binary}")
    failures = 0
    for name in names:
        work = base / name
        work.mkdir()
        mock = Mock(work)
        harness = HARNESSES[name](work, mock, zdack_dir)
        if harness.cli is None:
            print(f"{name:9} SKIP  not installed (or set ZDACK_E2E_{name.upper()})")
            mock.stop()
            continue
        try:
            harness.setup()
            for label, scenario in SCENARIOS.items():
                try:
                    ok, detail = scenario(harness)
                except Exception as e:  # noqa: BLE001 – report and go on with the next scenario
                    ok, detail = False, f"error: {e}"
                failures += not ok
                print(f"{name:9} {'PASS' if ok else 'FAIL'}  {label:8} {detail}", flush=True)
        finally:
            mock.stop()
    print(f"\nworkspace: {base}")
    return 1 if failures else 0


if __name__ == "__main__":
    sys.exit(main())
