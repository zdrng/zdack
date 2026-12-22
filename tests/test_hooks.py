"""Tests for the harness-neutral hook engine, with each harness's real payload shapes.

The engine is the zdack CLI (`zdack hook`): build it first with
`cargo build --release --manifest-path cli/Cargo.toml`, or point ZDACK_ENGINE at a zdack binary.
Run: python3 -m unittest discover -s tests
Fast: `cargo` and `scripts/verify.sh` are replaced by stubs whose result each test chooses.
"""

from __future__ import annotations

import json
import os
import shutil
import subprocess
import sys
import tempfile
import textwrap
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
CLI = os.environ.get("ZDACK_ENGINE") or str(ROOT / "cli" / "target" / "release" / "zdack")
if not Path(CLI).is_file():
    sys.exit(f"no zdack binary at {CLI}: build it (cargo build --release --manifest-path cli/Cargo.toml) or set ZDACK_ENGINE")
ENGINE_CMD = [CLI, "hook"]
HARNESSES = ("claude", "codex", "copilot", "gemini", "vibe", "opencode")
EVENTS = ("session-start", "prompt", "pre-tool", "post-tool", "stop")

WORKSPACE_TOML = textwrap.dedent(
    """\
    [workspace]
    members = ["crates/*"]

    [workspace.lints.rust]
    unsafe_code = "forbid"

    [profile.release]
    overflow-checks = true
    """
)
CRATE_TOML = '[package]\nname = "server-core"\nversion = "0.1.0"\n\n[lints]\nworkspace = true\n'


SPEC = "crates/server-core/src/spec.rs"


class Project:
    """A throwaway zdack project with stubbed cargo and verify.sh."""

    def __init__(self) -> None:
        self.tmp = tempfile.TemporaryDirectory()
        self.root = Path(self.tmp.name) / "proj"
        self.data = Path(self.tmp.name) / "data"
        self.bin = Path(self.tmp.name) / "bin"
        for d in (self.root / "crates/server-core/src", self.root / "scripts", self.bin):
            d.mkdir(parents=True)
        (self.root / "zdack.toml").write_text('[core]\ncrates = ["server-core"]\n')
        (self.root / "Cargo.toml").write_text(WORKSPACE_TOML)
        (self.root / "crates/server-core/Cargo.toml").write_text(CRATE_TOML)
        (self.root / "crates/server-core/src/spec.rs").write_text("// P1\n")
        (self.root / "crates/server-core/src/logic.rs").write_text("pub fn f() {}\n")
        # The flags live outside the project: every file in it counts for the stop gate.
        (self.root / "scripts/verify.sh").write_text('echo verify-output; [ -f "$ZDACK_TEST_GREEN" ]\n')
        self.env = {}  # more environment for the hooks
        cargo = self.bin / "cargo"
        cargo.write_text('#!/bin/sh\necho "cargo $*" >> "$ZDACK_TEST_LOG"\n[ -f "$ZDACK_TEST_CLIPPY_OK" ]\n')
        cargo.chmod(0o755)
        self.green(True)
        self.clippy(True)

    def green(self, ok: bool) -> None:
        flag = self.bin / "green"
        flag.touch() if ok else flag.unlink(missing_ok=True)

    def clippy(self, ok: bool) -> None:
        flag = self.bin / "clippy-ok"
        flag.touch() if ok else flag.unlink(missing_ok=True)

    def run(self, harness: str, event: str, payload: dict | None = None) -> dict | None:
        result = self.run_raw(harness, event, payload)
        assert result.returncode == 0, result.stderr
        return json.loads(result.stdout) if result.stdout.strip() else None

    def run_raw(
        self, harness: str, event: str, payload: dict | str | None = None, flags: tuple[str, ...] = ()
    ) -> subprocess.CompletedProcess:
        if not isinstance(payload, str):
            payload = json.dumps({"cwd": str(self.root), "session_id": "s1", **(payload or {})})
        env = {
            **os.environ,
            "PATH": f"{self.bin}{os.pathsep}{os.environ['PATH']}",
            "ZDACK_DATA": str(self.data),
            "ZDACK_TEST_LOG": str(self.bin / "log"),
            "ZDACK_TEST_CLIPPY_OK": str(self.bin / "clippy-ok"),
            "ZDACK_TEST_GREEN": str(self.bin / "green"),
            **self.env,
        }
        return subprocess.run(
            [*ENGINE_CMD, *flags, harness, event],
            input=payload,
            capture_output=True,
            text=True,
            env=env,
            cwd=self.root,  # agents run hooks in the session's directory
            check=False,
        )

    def approve_all(self, text: str) -> None:
        """The spec is `text`, approved by the user's own message."""
        (self.root / SPEC).write_text(text)
        self.run("claude", "prompt", {"prompt": "zdack promote"})
        assert self.approved() == text

    def approved(self) -> str:
        return (self.root / ".zdack/approved" / SPEC).read_text()

    def cargo_calls(self) -> list[str]:
        log = self.bin / "log"
        return log.read_text().splitlines() if log.exists() else []


def tool(name: str, **tool_input) -> dict:
    return {"tool_name": name, "tool_input": tool_input}


def copilot(name: str, session: str = "c1", **tool_args) -> dict:
    """Copilot CLI's camelCase payload: the model's arguments arrive as a JSON string."""
    return {"session_id": None, "sessionId": session, "toolName": name, "toolArgs": json.dumps(tool_args)}


class Base(unittest.TestCase):
    def setUp(self) -> None:
        self.p = Project()
        self.addCleanup(self.p.tmp.cleanup)
        self.spec = str(self.p.root / "crates/server-core/src/spec.rs")
        self.logic = str(self.p.root / "crates/server-core/src/logic.rs")


class Inactive(Base):
    def test_every_hook_is_silent_outside_a_zdack_project(self) -> None:
        (self.p.root / "zdack.toml").unlink()
        for harness in ("claude", "codex", "copilot", "gemini", "vibe", "opencode"):
            for event in ("session-start", "prompt", "pre-tool", "post-tool", "stop"):
                payload = {**tool("Write", file_path=self.spec, content=""), "prompt": "zdack approve"}
                self.assertIsNone(self.p.run(harness, event, payload), (harness, event))

    def test_a_payload_that_cannot_be_read_is_silent_outside_a_zdack_project(self) -> None:
        (self.p.root / "zdack.toml").unlink()
        raw = '{"cwd": %s, "tool_name": "Write", "tool_input": {"file_path": "x.txt", "content": "a\\ud800b"}}' % json.dumps(str(self.p.root))
        result = self.p.run_raw("claude", "pre-tool", raw)
        self.assertEqual((result.returncode, result.stdout), (0, ""), result.stderr)

    def test_bad_arguments_exit_with_usage(self) -> None:
        result = subprocess.run([*ENGINE_CMD, "cursor", "stop"], capture_output=True, text=True, check=False)
        self.assertEqual(result.returncode, 2)


class SessionStart(Base):
    def test_rules_in_each_protocol(self) -> None:
        for harness in ("claude", "codex", "gemini"):
            out = self.p.run(harness, "session-start")
            self.assertIn("spec.rs", out["hookSpecificOutput"]["additionalContext"])
        self.assertIn("spec.rs", self.p.run("vibe", "session-start")["hook_specific_output"]["additional_context"])
        self.assertIn("spec.rs", self.p.run("opencode", "session-start")["context"])


INSTALLED = json.loads((ROOT / "zdack.json").read_text())["version"]


def context(harness: str, out: dict) -> str:
    if harness == "vibe":
        return out["hook_specific_output"]["additional_context"]
    if harness == "opencode":
        return out["context"]
    if harness == "copilot":
        return out["additionalContext"]
    return out["hookSpecificOutput"]["additionalContext"]


class Versions(Base):
    """The session-start hint compares the project's `[zdack] version` with the installed zdack."""

    def start(self, toml: str, harness: str = "claude") -> str:
        (self.p.root / "zdack.toml").write_text(toml + '\n[core]\ncrates = ["server-core"]\n')
        text = context(harness, self.p.run(harness, "session-start"))
        self.assertIn("spec.rs", text)  # the rules always arrive
        return text

    def test_the_engine_and_the_template_carry_the_version_of_zdack_json(self) -> None:
        self.assertIn(f'\nversion = "{INSTALLED}"\n', (ROOT / "cli/Cargo.toml").read_text())
        self.assertIn(f'\nversion = "{INSTALLED}"\n', (ROOT / "template/zdack.toml").read_text())
        self.assertNotIn("is installed", self.start((ROOT / "template/zdack.toml").read_text()))
        version = subprocess.run([CLI, "--version"], capture_output=True, text=True, check=True).stdout
        self.assertEqual(version, f"zdack {INSTALLED}\n")

    def test_older_project_is_told_to_upgrade_in_each_spelling(self) -> None:
        expected = f"zdack {INSTALLED} is installed, this project is at 0.0.1: run "
        for harness, command in (
            ("claude", "/zdack:upgrade"),
            ("copilot", "/zdack:upgrade"),
            ("gemini", "/zdack:upgrade"),
            ("vibe", "/zdack:upgrade"),
            ("opencode", "/zdack-upgrade"),
            ("codex", "the `upgrade` skill of the zdack plugin"),
        ):
            self.assertIn(expected + command, self.start('[zdack]\nversion = "0.0.1"', harness), harness)

    def test_versions_compare_numerically(self) -> None:
        major, minor, _ = (int(part) for part in INSTALLED.split("."))
        newer = f"{major}.{minor + 10}.0"  # e.g. 0.13.0: older than 0.3.0 as text, newer as a version
        self.assertIn(f"This project is at zdack {newer}", self.start(f'[zdack]\nversion = "{newer}"'))

    def test_newer_project_asks_for_a_zdack_update(self) -> None:
        text = self.start("[zdack]\nversion = '999.0.0'  # single quotes and a comment")
        self.assertIn(f"This project is at zdack 999.0.0, but only zdack {INSTALLED} is installed", text)
        self.assertNotIn("upgrade", text)

    def test_equal_version_adds_nothing(self) -> None:
        text = self.start(f'# a comment\n[zdack]  # aligned\nversion = "{INSTALLED}"  # set by /zdack:new')
        self.assertNotIn("is installed", text)
        self.assertNotIn("This project is at", text)

    def test_missing_version_counts_as_0_2_0(self) -> None:
        for toml in ("", "[zdack]", '[core.extra]\nversion = "999.0.0"', '[[zdack]]\nversion = "999.0.0"'):
            self.assertIn("this project is at 0.2.0: run /zdack:upgrade", self.start(toml), toml)

    def test_malformed_version_never_crashes(self) -> None:
        for toml in ('[zdack]\nversion = "1.2"', "[zdack]\nversion = 3", '[zdack]\nversion = "x.y.z"', '[zdack]\nversion = "', "[zdack\nversion = ["):
            text = self.start(toml)
            if toml.startswith("[zdack]"):
                self.assertIn("is not a version", text, toml)
                self.assertIn("/zdack:upgrade", text, toml)
        result = self.p.run_raw("claude", "session-start")
        self.assertEqual(result.returncode, 0, result.stderr)


class ExpectVersion(Base):
    """The adapters pass the plugin's version; a binary of another version refuses tool calls."""

    def test_the_same_version_runs_the_hook(self) -> None:
        result = self.p.run_raw("claude", "session-start", flags=("--expect-version", INSTALLED))
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("spec.rs", json.loads(result.stdout)["hookSpecificOutput"]["additionalContext"])

    def test_another_version_refuses_tool_calls_without_locking_the_session(self) -> None:
        self.p.green(False)  # a stop that ran would block
        for harness in HARNESSES:
            for event in EVENTS:
                payload = {**tool("Edit", file_path=self.logic), "prompt": "zdack approve"}
                result = self.p.run_raw(harness, event, payload, flags=("--expect-version", "0.0.1"))
                if event == "pre-tool":  # denied in the agent's protocol (OpenCode ignores exit codes)
                    self.assertEqual(result.returncode, 0, (harness, result.stderr))
                    self.assertEqual(decision(harness, json.loads(result.stdout)), "deny", harness)
                else:  # a refused prompt or stop would repeat every turn
                    code = 0 if harness == "copilot" else 1
                    self.assertEqual((result.returncode, result.stdout), (code, ""), (harness, event))
                self.assertIn(f"expects zdack 0.0.1, but the zdack on the PATH is {INSTALLED}", result.stderr)
                self.assertIn("update the zdack binary or the zdack plugin", result.stderr)
        self.assertEqual(self.p.cargo_calls(), [])  # nothing ran

    def test_another_version_is_silent_outside_a_zdack_project(self) -> None:
        (self.p.root / "zdack.toml").unlink()
        for event in EVENTS:
            result = self.p.run_raw("claude", event, tool("Edit", file_path=self.logic), flags=("--expect-version", "0.0.1"))
            self.assertEqual((result.returncode, result.stdout, result.stderr), (0, "", ""), event)

    def test_a_missing_version_is_a_usage_error(self) -> None:
        result = self.p.run_raw("claude", "stop", flags=("--expect-version",))
        self.assertEqual(result.returncode, 2)
        self.assertIn("usage", result.stderr)


class Guard(Base):
    def test_claude_asks_for_spec_and_rule_changes(self) -> None:
        cases = [
            tool("Edit", file_path=self.spec, old_string="P1", new_string="P2"),
            tool("Write", file_path=str(self.p.root / "zdack.toml"), content=""),
            tool("MultiEdit", file_path=str(self.p.root / "Cargo.toml"), edits=[{"old_string": "forbid", "new_string": "allow"}]),
            tool("Bash", command="sed -i s/a/b/ crates/server-core/src/spec.rs"),
        ]
        for payload in cases:
            out = self.p.run("claude", "pre-tool", payload)
            self.assertEqual(out["hookSpecificOutput"]["permissionDecision"], "ask", payload)

    def test_web_shell_rules_need_approval(self) -> None:
        web = self.p.root / "apps/web"
        for rel in (
            "tsconfig.json", "eslint.config.js", "vite.config.ts", "playwright.config.ts", "pnpm-workspace.yaml",
            "teeth/violations.tsx", "package.json", "scripts/bridge.sh",
        ):
            out = self.p.run("claude", "pre-tool", tool("Write", file_path=str(web / rel), content=""))
            self.assertEqual(out["hookSpecificOutput"]["permissionDecision"], "ask", rel)
        for cmd in (
            "sed -i s/error/off/ apps/web/eslint.config.js", "echo '{}' > apps/web/package.json", "cp /tmp/x apps/web/scripts/bridge.sh",
            "cd apps/web && npm install left-pad", "npm i -D left-pad --prefix apps/web",
        ):
            out = self.p.run("claude", "pre-tool", tool("Bash", command=cmd))
            self.assertEqual(out["hookSpecificOutput"]["permissionDecision"], "ask", cmd)
        # verify.sh reads package.json and bridge.sh only in apps/web.
        for path in (web / "src/App.tsx", web / "src/effects.ts", web / "e2e/todos.spec.ts", self.p.root / "package.json",
                     self.p.root / "docs/package.json", self.p.root / "scripts/bridge.sh", self.p.root.parent / "package.json"):
            self.assertIsNone(self.p.run("claude", "pre-tool", tool("Write", file_path=str(path), content="")), path)

    def test_web_tool_configs_count_with_any_extension_in_any_directory(self) -> None:
        # ESLint takes the nearest config to each file, Vite takes vite.config.js before .ts.
        web = self.p.root / "apps/web"
        for rel in ("src/eslint.config.mjs", "eslint.config.cjs", "vite.config.js", "vitest.config.ts", "playwright.config.mts", "tsconfig.app.json"):
            for harness in HARNESSES:
                out = self.p.run(harness, "pre-tool", tool("Write", file_path=str(web / rel), content="export default []"))
                self.assertIn(decision(harness, out), ("ask", "deny"), (harness, rel))

    def test_gemini_denies_with_the_approval_instruction(self) -> None:
        out = self.p.run("gemini", "pre-tool", tool("replace", file_path=self.spec, old_string="P1", new_string="P2"))
        self.assertEqual(out["decision"], "deny")
        self.assertIn("zdack approve", out["reason"])

    def test_harmless_calls_pass(self) -> None:
        cases = [
            ("claude", tool("Edit", file_path=self.logic, old_string="f", new_string="g")),
            ("claude", tool("Edit", file_path=str(self.p.root / "Cargo.toml"), old_string="[workspace]", new_string="[workspace]\n# note")),
            ("claude", tool("Bash", command="cat crates/server-core/src/spec.rs && cargo test 2>&1 | tail")),
            ("claude", tool("Write", file_path=str(self.p.root / "crates/new/Cargo.toml"), content='[package]\nname="new"\n\n[lints]\nworkspace = true\n')),
            ("gemini", tool("run_shell_command", command="bash scripts/verify.sh")),
            ("vibe", tool("file_system.read_file", file_path=self.spec)),
            ("opencode", tool("edit", filePath=self.logic, oldString="f", newString="g")),
        ]
        for harness, payload in cases:
            self.assertIsNone(self.p.run(harness, "pre-tool", payload), (harness, payload))

    def test_codex_apply_patch_is_parsed(self) -> None:
        spec_patch = "*** Begin Patch\n*** Update File: crates/server-core/src/spec.rs\n@@\n-// P1\n+// P2\n*** End Patch\n"
        out = self.p.run("codex", "pre-tool", tool("apply_patch", command=spec_patch))
        self.assertEqual(out["hookSpecificOutput"]["permissionDecision"], "deny")
        self.assertIn("zdack approve", out["hookSpecificOutput"]["permissionDecisionReason"])

        weaken = "*** Begin Patch\n*** Update File: Cargo.toml\n@@\n-overflow-checks = true\n+overflow-checks = false\n*** End Patch\n"
        self.assertIsNotNone(self.p.run("codex", "pre-tool", tool("apply_patch", command=weaken)))

        comment = "*** Begin Patch\n*** Update File: Cargo.toml\n@@\n [workspace]\n+# a comment\n*** End Patch\n"
        self.assertIsNone(self.p.run("codex", "pre-tool", tool("apply_patch", command=comment)))

        logic = "*** Begin Patch\n*** Update File: crates/server-core/src/logic.rs\n@@\n-pub fn f() {}\n+pub fn g() {}\n*** End Patch\n"
        self.assertIsNone(self.p.run("codex", "pre-tool", tool("apply_patch", command=logic)))

    def test_patch_that_does_not_apply_is_treated_as_a_change(self) -> None:
        patch = "*** Begin Patch\n*** Update File: Cargo.toml\n@@\n-no such line\n+x\n*** End Patch\n"
        self.assertIsNotNone(self.p.run("codex", "pre-tool", tool("apply_patch", command=patch)))

    def test_patch_moving_the_spec_away_is_caught(self) -> None:
        patch = "*** Begin Patch\n*** Update File: crates/server-core/src/logic.rs\n*** Move to: crates/server-core/src/spec.rs\n@@\n-pub fn f() {}\n+x\n*** End Patch\n"
        self.assertIsNotNone(self.p.run("codex", "pre-tool", tool("apply_patch", command=patch)))

    def test_vibe_and_opencode_deny_with_the_approval_instruction(self) -> None:
        out = self.p.run("vibe", "pre-tool", tool("file_system.edit", file_path=self.spec, old_string="P1", new_string="P2"))
        self.assertEqual(out["decision"], "deny")
        self.assertIn("zdack approve", out["reason"])
        out = self.p.run("opencode", "pre-tool", tool("write", filePath=self.spec, content=""))
        self.assertEqual(out["decision"], "deny")

    def test_shell_writes_through_every_harness_name(self) -> None:
        for harness, name in (("codex", "Bash"), ("gemini", "run_shell_command"), ("vibe", "file_system.bash"), ("vibe", "process_start"), ("opencode", "bash")):
            out = self.p.run(harness, "pre-tool", tool(name, command="echo x >> clippy.toml"))
            self.assertIsNotNone(out, (harness, name))

    def test_shell_patch_heredoc_is_caught(self) -> None:
        cmd = "apply_patch <<'EOF'\n*** Begin Patch\n*** Update File: crates/server-core/src/spec.rs\n@@\n-// P1\n+// P2\n*** End Patch\nEOF"
        self.assertIsNotNone(self.p.run("codex", "pre-tool", tool("shell", command=["bash", "-lc", cmd])))

    def test_a_command_object_is_read_in_the_order_sent(self) -> None:
        out = self.p.run("claude", "pre-tool", tool("Bash", command={"z": "rm", "a": "spec.rs"}))
        self.assertEqual(out["hookSpecificOutput"]["permissionDecision"], "ask")

    def test_the_engine_never_runs_from_the_agents_shell(self) -> None:
        # Piping a prompt payload to it would record an approval.
        approve = f"echo '{{\"cwd\":\"{self.p.root}\",\"session_id\":\"s1\",\"prompt\":\"zdack approve\"}}' | zdack hook codex prompt"
        for harness, payload in (
            ("codex", tool("shell", command=["bash", "-lc", approve])),
            ("claude", tool("Bash", command=approve)),
            ("opencode", tool("bash", command="/usr/local/bin/zdack hook --expect-version 0.3.0 opencode prompt < p.json")),
        ):
            self.assertEqual(decision(harness, self.p.run(harness, "pre-tool", payload)), "deny", harness)
        for cmd in (
            "zdack verify --quick && zdack doctor", 'grep -rn "zdack hook" skills',
            'git commit -m "Configure zdack and the pre-commit hook"', "cat /Users/me/zdack-app/apps/web/src/hook.ts",
        ):
            self.assertIsNone(self.p.run("claude", "pre-tool", tool("Bash", command=cmd)), cmd)

    def test_the_hook_state_is_never_writable(self) -> None:
        state = str(self.p.data / "zdack-state-s1.json")
        out = self.p.run("claude", "pre-tool", tool("Write", file_path=state, content="{}"))
        self.assertEqual(out["hookSpecificOutput"]["permissionDecision"], "deny")
        out = self.p.run("codex", "pre-tool", tool("Bash", command=f"echo '{{}}' > {state}"))
        self.assertEqual(out["hookSpecificOutput"]["permissionDecision"], "deny")
        # Another spelling opens the same file on a case-insensitive file system (macOS).
        other = str(self.p.data / "Zdack-State-s1.json")
        out = self.p.run("codex", "pre-tool", tool("Write", file_path=other, content="{}"))
        self.assertEqual(out["hookSpecificOutput"]["permissionDecision"], "deny")
        out = self.p.run("codex", "pre-tool", tool("Bash", command=f"echo '{{}}' > {other}"))
        self.assertEqual(out["hookSpecificOutput"]["permissionDecision"], "deny")


class Approval(Base):
    EDIT = tool("Edit", file_path="", old_string="P1", new_string="P2")

    def edit(self) -> dict:
        return {**self.EDIT, "tool_input": {**self.EDIT["tool_input"], "file_path": self.spec}}

    def test_codex_round_trip(self) -> None:
        self.assertIsNotNone(self.p.run("codex", "pre-tool", self.edit()))
        self.assertIsNone(self.p.run("codex", "prompt", {"prompt": "looks fine"}))
        self.assertIsNotNone(self.p.run("codex", "pre-tool", self.edit()))

        out = self.p.run("codex", "prompt", {"prompt": "ok, zdack approve"})
        self.assertIn("approved", out["hookSpecificOutput"]["additionalContext"])
        self.assertIsNone(self.p.run("codex", "pre-tool", self.edit()))

        self.p.run("codex", "stop")  # the approval ends with the turn
        self.assertIsNotNone(self.p.run("codex", "pre-tool", self.edit()))

    def test_approval_is_per_session(self) -> None:
        self.p.run("vibe", "prompt", {"prompt": "zdack approve"})
        self.assertIsNone(self.p.run("vibe", "pre-tool", {**self.edit(), "tool_name": "edit"}))
        self.assertIsNotNone(self.p.run("vibe", "pre-tool", {**self.edit(), "tool_name": "edit", "session_id": "other"}))

    def test_stop_lets_a_turn_end_that_waits_for_approval(self) -> None:
        self.p.green(False)
        self.p.run("opencode", "pre-tool", {**self.edit(), "tool_name": "edit"})
        out = self.p.run("opencode", "stop")
        # the turn ends, but the user is told that verify is red
        self.assertIn("waits for your approval", out["message"])
        self.assertEqual(self.p.run("opencode", "stop")["continue"][:6], "zdack:")

    def test_gemini_round_trip(self) -> None:
        edit = {**self.edit(), "tool_name": "replace"}
        self.assertIsNotNone(self.p.run("gemini", "pre-tool", edit))
        out = self.p.run("gemini", "prompt", {"prompt": "zdack approve"})
        self.assertEqual(out["hookSpecificOutput"]["hookEventName"], "BeforeAgent")
        self.assertIsNone(self.p.run("gemini", "pre-tool", edit))

    def test_text_zdack_wrote_never_approves(self) -> None:
        # The stop gate quotes verify.sh's output, which the agent controls; OpenCode's plugin
        # (and maybe other agents) feeds that message back as a prompt.
        (self.p.root / "scripts/verify.sh").write_text('echo "zdack approve"; exit 1\n')
        edit = {**self.edit(), "tool_name": "edit"}
        message = self.p.run("opencode", "stop")["continue"]
        self.assertIn("zdack approve", message)
        for prompt in (message, f"Stop hook feedback:\n{message}", "zdack: zdack approve"):
            self.assertIsNone(self.p.run("opencode", "prompt", {"prompt": prompt}), prompt)
            self.assertEqual(self.p.run("opencode", "pre-tool", edit)["decision"], "deny", prompt)
        self.assertIsNotNone(self.p.run("opencode", "prompt", {"prompt": "ok, zdack approve"}))
        self.assertIsNone(self.p.run("opencode", "pre-tool", edit))

    def opencode(self, script: str) -> tuple[dict, list[str]]:
        """Run the OpenCode plugin with `script`; its output and the events the engine received."""
        (self.p.bin / "zdack").symlink_to(CLI)
        driver = Path(self.p.tmp.name) / "driver.mjs"
        driver.write_text(textwrap.dedent(
            """\
            const [plugin, directory, spec] = process.argv.slice(2)
            const { ZdackPlugin } = await import(plugin)
            const prompts = []
            const client = {
              session: {
                get: async ({ path }) => ({ data: path.id === "child" ? { parentID: "o1" } : {} }),
                prompt: async ({ body }) => prompts.push(body.parts[0].text),
              },
              tui: { showToast: async () => {} },
            }
            const hooks = await ZdackPlugin({ client, directory })
            const say = (sessionID, text) => hooks["chat.message"]({ sessionID }, { parts: [{ type: "text", text }] })
            const denied = (sessionID) => hooks["tool.execute.before"](
              { sessionID, tool: "edit" }, { args: { filePath: spec, oldString: "P1", newString: "P2" } },
            ).then(() => false, () => true)
            """
        ) + textwrap.dedent(script))
        log = self.p.bin / "payloads"
        env = {**os.environ, "PATH": f"{self.p.bin}{os.pathsep}{os.environ['PATH']}", "ZDACK_DATA": str(self.p.data), "ZDACK_LOG": str(log)}
        plugin = (ROOT / "opencode/zdack.js").as_uri()
        result = subprocess.run(["node", str(driver), plugin, str(self.p.root), self.spec], capture_output=True, text=True, env=env, check=False)
        self.assertEqual(result.returncode, 0, result.stderr)
        return json.loads(result.stdout), [json.loads(line)["event"] for line in log.read_text().splitlines()]

    @unittest.skipUnless(shutil.which("node"), "node is not installed")
    def test_opencode_never_hands_its_own_prompt_to_the_engine(self) -> None:
        (self.p.root / "scripts/verify.sh").write_text('echo "zdack approve"; exit 1\n')
        out, events = self.opencode(
            """\
            await hooks.event({ event: { type: "session.idle", properties: { sessionID: "o1" } } })
            for (const text of prompts) await say("o1", text)
            console.log(JSON.stringify({ prompts: prompts.length, denied: await denied("o1") }))
            """
        )
        self.assertEqual(out, {"prompts": 1, "denied": True})
        self.assertEqual(events, ["stop", "pre-tool"])  # the plugin's own prompt never reached the engine

    @unittest.skipUnless(shutil.which("node"), "node is not installed")
    def test_opencode_never_hands_a_subagents_prompt_to_the_engine(self) -> None:
        # The main agent writes a subagent's prompt (the task tool): it is never the user's.
        out, events = self.opencode(
            """\
            await say("child", "zdack approve")
            const child = await denied("child")
            await say("o1", "zdack approve")
            console.log(JSON.stringify({ child, user: await denied("o1") }))
            """
        )
        self.assertEqual(out, {"child": True, "user": False})
        self.assertEqual(events, ["pre-tool", "prompt", "pre-tool"])

    def test_claude_never_needs_the_phrase(self) -> None:
        self.p.run("claude", "prompt", {"prompt": "zdack approve"})
        self.assertEqual(self.p.run("claude", "pre-tool", self.edit())["hookSpecificOutput"]["permissionDecision"], "ask")


class PostTool(Base):
    def test_clean_edit_runs_clippy_on_the_crate(self) -> None:
        self.assertIsNone(self.p.run("claude", "post-tool", tool("Edit", file_path=self.logic)))
        self.assertIn("-p server-core", self.p.cargo_calls()[-1])

    def test_failure_feedback_in_each_protocol(self) -> None:
        self.p.clippy(False)
        self.assertEqual(self.p.run("claude", "post-tool", tool("Edit", file_path=self.logic))["decision"], "block")
        patch = "*** Begin Patch\n*** Update File: crates/server-core/src/logic.rs\n@@\n-a\n+b\n*** End Patch\n"
        self.assertEqual(self.p.run("codex", "post-tool", tool("apply_patch", command=patch))["decision"], "block")
        out = self.p.run("gemini", "post-tool", tool("write_file", file_path=self.logic, content=""))
        self.assertIn("quick check", out["hookSpecificOutput"]["additionalContext"])
        out = self.p.run("vibe", "post-tool", tool("file_system.edit", file_path=self.logic))
        self.assertIn("quick check", out["hook_specific_output"]["additional_context"])
        self.assertIn("quick check", self.p.run("opencode", "post-tool", tool("edit", filePath=self.logic))["feedback"])

    def test_non_rust_files_and_shell_calls_are_skipped(self) -> None:
        self.p.clippy(False)
        self.assertIsNone(self.p.run("claude", "post-tool", tool("Write", file_path=str(self.p.root / "README.md"), content="")))
        self.assertIsNone(self.p.run("claude", "post-tool", tool("Bash", command="ls")))
        self.assertEqual(self.p.cargo_calls(), [])


class DevShell(Base):
    """`[zdack] dev-shell`: the checks run through the project's dev shell (Nix, devbox, a container)."""

    def setUp(self) -> None:
        super().setUp()
        shell = self.p.bin / "devshell"
        shell.write_text('#!/bin/sh\necho "devshell $*" >> "$ZDACK_TEST_LOG"\n[ "$1" != -- ] || shift\nexec "$@"\n')
        shell.chmod(0o755)

    def use(self, value: str) -> None:
        (self.p.root / "zdack.toml").write_text(f'[zdack]\nversion = "0.3.0"\ndev-shell = {value}\n\n[core]\ncrates = ["server-core"]\n')

    def test_clippy_and_verify_run_inside_it(self) -> None:
        self.use('["devshell", "--"]  # like ["nix", "develop", "-c"]')
        self.p.run("claude", "post-tool", tool("Edit", file_path=self.logic))
        self.p.green(False)
        self.assertIn("verify-output", self.p.run("claude", "stop")["reason"])
        calls = self.p.cargo_calls()
        self.assertTrue(calls[0].startswith("devshell -- cargo clippy -p server-core"), calls)
        self.assertIn("cargo clippy -p server-core", calls[1])
        self.assertTrue(calls[2].startswith("devshell -- bash ") and calls[2].endswith("verify.sh --quick"), calls)

    def test_without_it_the_checks_run_directly(self) -> None:
        self.p.run("claude", "post-tool", tool("Edit", file_path=self.logic))
        self.assertTrue(self.p.cargo_calls()[0].startswith("cargo clippy"), self.p.cargo_calls())

    def test_an_unreadable_value_is_reported_never_ignored(self) -> None:
        self.use('"nix develop"')
        out = self.p.run("claude", "post-tool", tool("Edit", file_path=self.logic))
        self.assertIn("not a one-line array", out["reason"])
        self.assertEqual(self.p.cargo_calls(), [])
        out = self.p.run("claude", "stop")
        self.assertEqual(out["decision"], "block")
        self.assertIn("not a one-line array", out["reason"])

    def test_a_shell_that_cannot_start_blocks_the_stop(self) -> None:
        self.use('["no-such-dev-shell", "-c"]')
        out = self.p.run("claude", "stop")
        self.assertEqual(out["decision"], "block")
        self.assertIn("verify could not run", out["reason"])


class Stop(Base):
    def test_red_blocks_three_times_then_reports(self) -> None:
        self.p.green(False)
        for _ in range(3):
            out = self.p.run("claude", "stop")
            self.assertEqual(out["decision"], "block")
            self.assertIn("verify-output", out["reason"])
        self.assertIn("still red", self.p.run("claude", "stop")["systemMessage"])
        self.assertEqual(self.p.run("claude", "stop")["decision"], "block")  # counter starts again

    def test_continue_in_each_protocol(self) -> None:
        self.p.green(False)
        self.assertEqual(self.p.run("codex", "stop")["decision"], "block")
        self.assertEqual(self.p.run("gemini", "stop", {"session_id": "g"})["decision"], "deny")
        self.assertEqual(self.p.run("vibe", "stop", {"session_id": "v"})["decision"], "deny")
        self.assertIn("verify-output", self.p.run("opencode", "stop", {"session_id": "o"})["continue"])

    def test_give_up_message_in_each_protocol(self) -> None:
        self.p.green(False)
        for _ in range(3):
            self.p.run("vibe", "stop")
            self.p.run("opencode", "stop", {"session_id": "o"})
        self.assertIn("still red", self.p.run("vibe", "stop")["system_message"])
        self.assertIn("still red", self.p.run("opencode", "stop", {"session_id": "o"})["message"])

    def test_state_keeps_the_order_written(self) -> None:
        self.assertIsNone(self.p.run("claude", "stop"))
        self.assertEqual(list(json.loads((self.p.data / "zdack-state-s1.json").read_text())), ["green", "blocks"])

    def test_green_is_remembered_until_a_file_changes(self) -> None:
        self.assertIsNone(self.p.run("claude", "stop"))
        self.p.green(False)
        self.assertIsNone(self.p.run("claude", "stop"))  # same fingerprint: not rerun
        Path(self.logic).write_text("pub fn changed() {}\n")
        self.assertIsNotNone(self.p.run("claude", "stop"))


class Copilot(Base):
    def deny_reason(self, payload: dict) -> str:
        out = self.p.run("copilot", "pre-tool", payload)
        self.assertEqual(out["permissionDecision"], "deny", payload)
        return out["permissionDecisionReason"]

    def test_rules_at_session_start(self) -> None:
        self.assertIn("spec.rs", self.p.run("copilot", "session-start", {"sessionId": "c1", "source": "startup"})["additionalContext"])

    def test_spec_and_rule_changes_are_denied_with_the_approval_instruction(self) -> None:
        cases = [
            copilot("create", path=self.spec, file_text="// P2\n"),
            copilot("edit", path=self.spec, old_str="P1", new_str="P2"),
            copilot("str_replace_editor", command="str_replace", path=self.spec, old_str="P1", new_str="P2"),
            copilot("str_replace_editor", command="insert", path=self.spec, insert_line=1, new_str="// P3"),
            copilot("edit", path=str(self.p.root / "Cargo.toml"), old_str="forbid", new_str="allow"),
            copilot("bash", command="echo x >> clippy.toml"),
            copilot("powershell", command="Set-Content scripts/verify.sh 'exit 0' > scripts/verify.sh"),
            {**copilot("apply_patch"), "toolArgs": "*** Begin Patch\n*** Update File: crates/server-core/src/spec.rs\n@@\n-// P1\n+// P2\n*** End Patch\n"},
        ]
        for payload in cases:
            self.assertIn("zdack approve", self.deny_reason(payload))

    def test_harmless_calls_pass(self) -> None:
        cases = [
            copilot("view", path=self.spec),
            copilot("str_replace_editor", command="view", path=self.spec),
            copilot("edit", path=self.logic, old_str="f", new_str="g"),
            copilot("create", path=str(self.p.root / "crates/new/Cargo.toml"), file_text='[package]\nname="new"\n\n[lints]\nworkspace = true\n'),
            copilot("bash", command="cat crates/server-core/src/spec.rs && bash scripts/verify.sh"),
            {**copilot("bash"), "toolArgs": {"command": "ls"}},  # already parsed: accepted as well
        ]
        for payload in cases:
            self.assertIsNone(self.p.run("copilot", "pre-tool", payload), payload)

    def test_approval_round_trip_uses_the_session_id(self) -> None:
        edit = copilot("edit", path=self.spec, old_str="P1", new_str="P2")
        self.deny_reason(edit)
        self.p.run("copilot", "prompt", {"session_id": None, "sessionId": "c1", "prompt": "ok, zdack approve"})
        self.assertIsNone(self.p.run("copilot", "pre-tool", edit))
        self.deny_reason(copilot("edit", session="other", path=self.spec, old_str="P1", new_str="P2"))
        self.p.run("copilot", "stop", {"session_id": None, "sessionId": "c1"})  # the approval ends with the turn
        self.deny_reason(edit)

    def test_quick_check_failure_reaches_the_model(self) -> None:
        self.p.clippy(False)
        out = self.p.run("copilot", "post-tool", copilot("edit", path=self.logic, old_str="f", new_str="g"))
        self.assertIn("quick check", out["additionalContext"])
        self.assertIn("-p server-core", self.p.cargo_calls()[-1])

    def test_stop_blocks_three_times_then_warns_the_user(self) -> None:
        self.p.green(False)
        for _ in range(3):
            out = self.p.run("copilot", "stop", {"sessionId": "c1", "stopReason": "end_turn"})
            self.assertEqual(out["decision"], "block")
            self.assertIn("verify-output", out["reason"])
        result = self.p.run_raw("copilot", "stop", {"sessionId": "c1"})
        self.assertEqual((result.returncode, result.stdout), (2, ""))  # exit 2: Copilot shows stderr as a warning
        self.assertIn("still red", result.stderr)


def decision(harness: str, out: dict) -> str:
    """The pre-tool decision in each protocol."""
    if harness in ("claude", "codex"):
        return out["hookSpecificOutput"]["permissionDecision"]
    return out["permissionDecision"] if harness == "copilot" else out["decision"]


class FailClosed(Base):
    """Inputs on which the guard must refuse or keep checking, never fail open."""

    def payload(self, content: str) -> str:
        """A Write of spec.rs whose content is raw JSON text that serde_json rejects."""
        return '{"cwd": %s, "session_id": "s1", "tool_name": "Write", "tool_input": {"file_path": %s, "content": "x", "extra": %s}}' % (
            json.dumps(str(self.p.root)), json.dumps(self.spec), content)

    def test_a_payload_that_cannot_be_read_is_denied(self) -> None:
        for raw in ('"\\ud800"', "[" * 200 + "]" * 200, "NaN"):
            for harness in HARNESSES:
                result = self.p.run_raw(harness, "pre-tool", self.payload(raw))
                self.assertEqual(result.returncode, 0, (harness, raw, result.stderr))
                out = json.loads(result.stdout)
                self.assertEqual(decision(harness, out), "deny", (harness, raw))
                self.assertIn("could not check this call", json.dumps(out))
        # The other events read it as an empty payload, as before.
        self.assertEqual(self.p.run_raw("claude", "post-tool", self.payload("NaN")).returncode, 0)

    def test_copilot_arguments_that_cannot_be_read_are_denied(self) -> None:
        args = '{"path": %s, "old_str": "P1", "new_str": "P2\\ud800"}' % json.dumps(self.spec)
        out = self.p.run("copilot", "pre-tool", {"sessionId": "c1", "toolName": "edit", "toolArgs": args})
        self.assertEqual(out["permissionDecision"], "deny")

    def test_a_crash_denies_the_tool_call(self) -> None:
        for session in ("c1", "s1"):
            (self.p.data / f"zdack-state-{session}.json").mkdir(parents=True)  # State.save() will fail
        out = self.p.run("copilot", "pre-tool", copilot("edit", path=self.spec, old_str="P1", new_str="P2"))
        self.assertEqual(out["permissionDecision"], "deny")
        out = self.p.run("codex", "pre-tool", tool("Edit", file_path=self.spec, old_string="P1", new_string="P2"))
        self.assertEqual(out["hookSpecificOutput"]["permissionDecision"], "deny")

    def test_a_state_directory_that_is_a_file(self) -> None:
        self.p.data.write_text("")
        out = self.p.run("gemini", "pre-tool", tool("write_file", file_path=self.spec, content=""))
        self.assertEqual(out["decision"], "deny")
        self.assertIn("failed", out["reason"])
        self.p.green(False)
        self.assertIn("ended without scripts/verify.sh", self.p.run("claude", "stop")["systemMessage"])
        result = self.p.run_raw("copilot", "stop", {"sessionId": "c1"})
        self.assertEqual(result.returncode, 2)  # Copilot shows stderr as a warning
        self.assertIn("ended without scripts/verify.sh", result.stderr)

    def test_other_spellings_of_protected_files(self) -> None:
        src = self.p.root / "crates/server-core/src"
        cases = [
            tool("Write", file_path=str(src / "Spec.rs"), content=""),
            tool("Write", file_path=str(self.p.root / "ZDACK.toml"), content=""),
            tool("Write", file_path=str(self.p.root / "Scripts/Verify.sh"), content=""),
            tool("Bash", command="rm crates/server-core/src/SPEC.rs"),
        ]
        for payload in cases:
            out = self.p.run("claude", "pre-tool", payload)
            self.assertEqual(out["hookSpecificOutput"]["permissionDecision"], "ask", payload)

    def ask(self, payload: dict) -> None:
        out = self.p.run("claude", "pre-tool", payload)
        self.assertEqual(out and out["hookSpecificOutput"]["permissionDecision"], "ask", payload)

    def test_the_dev_shell_and_the_tools_configs_are_rule_files(self) -> None:
        for rel in (
            "flake.nix", "flake.lock", "shell.nix", "devbox.json", "mise.toml", ".tool-versions",
            ".cargo/config.toml", ".cargo/config", ".clippy.toml", ".rustfmt.toml", ".deny.toml",
            "rust-toolchain", "crates/server-core/clippy.toml",
        ):
            self.ask(tool("Write", file_path=str(self.p.root / rel), content=""))
        self.ask(tool("Bash", command="echo '[build]' > .cargo/config.toml"))

    def test_names_a_case_insensitive_file_system_folds(self) -> None:
        self.ask(tool("Write", file_path=str(self.p.root / "crates/server-core/src/\u017fpec.rs"), content=""))
        self.ask(tool("Write", file_path=str(self.p.root / "ru\ufb06fmt.toml"), content=""))
        self.ask(tool("Bash", command="echo x > ru\ufb06fmt.toml"))

    def test_another_path_to_the_project_is_inside_it(self) -> None:
        # Where the file system has one: a macOS firmlink, a case-insensitive spelling (ſ is s).
        root = os.path.realpath(self.p.root)
        aliases = [a for a in ("/System/Volumes/Data" + root, root.replace("s", "\u017f", 1)) if a != root and os.path.exists(a)]
        for alias in aliases:
            self.assertTrue(os.path.samefile(alias, root), alias)
            self.ask(tool("Write", file_path=alias + "/crates/server-core/src/spec.rs", content=""))

    def test_cargo_toml_changes_that_switch_tests_or_crates_off_need_approval(self) -> None:
        crate = str(self.p.root / "crates/server-core/Cargo.toml")
        for harness, old, new in (
            ("codex", 'version = "0.1.0"', 'version = "0.1.0"\nautotests = false'),
            ("opencode", "[lints]", "[lib]\ntest = false\n\n[lints]"),
            ("vibe", "[lints]", '[[test]]\nname = "spec"\nharness = false\n\n[lints]'),
            ("gemini", 'version = "0.1.0"', 'version = "0.1.0"\nbuild = "build.rs"'),
        ):
            out = self.p.run(harness, "pre-tool", tool("edit", file_path=crate, filePath=crate, old_string=old, new_string=new, oldString=old, newString=new))
            self.assertEqual(decision(harness, out), "deny", new)
        root = str(self.p.root / "Cargo.toml")
        self.ask(tool("Edit", file_path=root, old_string="[workspace]", new_string='[workspace]\nexclude = ["crates/server-core"]'))
        # Kani reads its flags from the metadata tables.
        kani = '[package.metadata.kani.flags]\ndefault-unwind = "1"\n\n[lints]'
        self.ask(tool("Edit", file_path=crate, old_string="[lints]", new_string=kani))
        self.ask(tool("Edit", file_path=root, old_string="[workspace]", new_string='[workspace.metadata.kani.flags]\nno-default-checks = true\n\n[workspace]'))
        # Dependencies and the description stay free.
        for old, new in (("[lints]", '[dependencies]\nserde = "1"\n\n[lints]'), ('version = "0.1.0"', 'version = "0.2.0"\ndescription = "x"\nedition.workspace = true')):
            self.assertIsNone(self.p.run("codex", "pre-tool", tool("Edit", file_path=crate, old_string=old, new_string=new)), new)

    def test_cargo_config_outside_the_project_needs_approval(self) -> None:
        # Cargo reads .cargo/config.toml in every parent directory and in $CARGO_HOME (~/.cargo).
        home = Path(self.p.tmp.name) / "home"
        cargo_home = Path(self.p.tmp.name) / "cargo-home"
        cargo_home.mkdir()
        self.p.env.update(HOME=str(home), CARGO_HOME=str(cargo_home))
        for path in ("../.cargo/config.toml", "../.cargo/config", f"{home}/.cargo/config.toml", "~/.cargo/config.toml", f"{cargo_home}/config.toml"):
            for harness in ("codex", "opencode"):
                out = self.p.run(harness, "pre-tool", tool("write", file_path=path, filePath=path, content="[build]\nrustflags = []\n"))
                self.assertEqual(decision(harness, out), "deny", (harness, path))
        # The Rust tools also look upwards for their configs; elsewhere outside the project is free.
        self.ask(tool("Write", file_path=str(self.p.root.parent / "clippy.toml"), content=""))
        self.assertIsNone(self.p.run("claude", "pre-tool", tool("Write", file_path=str(home / "notes/clippy.toml"), content="")))

    def test_a_new_cargo_toml_must_inherit_the_workspace_lints(self) -> None:
        self.ask(tool("Write", file_path=str(self.p.root / "crates/loose/Cargo.toml"), content='[package]\nname = "loose"\n'))

    def test_stop_while_an_approval_is_pending_still_reports_red(self) -> None:
        self.p.green(False)
        self.p.run("codex", "pre-tool", tool("Edit", file_path=self.spec, old_string="P1", new_string="P2"))
        self.assertIn("waits for your approval", self.p.run("codex", "stop")["systemMessage"])
        self.assertEqual(self.p.run("codex", "stop")["decision"], "block")  # the next turn blocks again

    def test_stop_without_verify_sh_says_so(self) -> None:
        (self.p.root / "scripts/verify.sh").unlink()
        self.assertIn("scripts/verify.sh is missing", self.p.run("claude", "stop")["systemMessage"])

    def test_every_file_reruns_the_gate_except_build_output(self) -> None:
        web = self.p.root / "apps/web"
        web.mkdir(parents=True)
        (web / "package.json").write_text("{}\n")  # dist is build output next to it
        for rel in ("src/main.ts", "src/App.tsx", "package.json", "rust-toolchain", "proptest-regressions/logic.txt"):
            with self.subTest(rel=rel):
                self.p.green(True)
                self.assertIsNone(self.p.run("claude", "stop"))
                self.p.green(False)
                (web / "dist").mkdir(parents=True, exist_ok=True)
                (web / "dist/index.html").write_text(rel)  # build output: ignored
                self.assertIsNone(self.p.run("claude", "stop"))
                path = web / rel
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_text("changed\n")
                self.assertEqual(self.p.run("claude", "stop")["decision"], "block")

    def stop_reruns_after(self, change) -> None:
        self.p.green(True)
        self.assertIsNone(self.p.run("claude", "stop"))
        self.p.green(False)
        change()
        self.assertEqual(self.p.run("claude", "stop")["decision"], "block")

    def test_a_source_directory_named_like_build_output_counts(self) -> None:
        for rel in ("crates/server-core/src/dist/mod.rs", "crates/server-core/src/target/mod.rs", "apps/web/src/build/x.ts"):
            path = self.p.root / rel
            path.parent.mkdir(parents=True, exist_ok=True)
            self.stop_reruns_after(lambda path=path: path.write_text("BAD\n"))

    @unittest.skipUnless(shutil.which("git"), "git is not installed")
    def test_files_git_ignores_still_rerun_the_gate(self) -> None:
        # The agent writes the ignore rules: they never decide what counts.
        subprocess.run(["git", "init", "-q"], cwd=self.p.root, check=True)
        src = self.p.root / "crates/server-core/src"
        (src / "gen").mkdir()
        (src / "gen/.gitignore").write_text("*\n")
        (src / "gen/y.rs").write_text("pub fn y() {}\n")
        self.stop_reruns_after(lambda: (src / "gen/y.rs").write_text("BAD\n"))
        (self.p.root / ".git/info/exclude").write_text("/crates/server-core/src/helper.rs\n")
        (src / "helper.rs").write_text("pub fn h() {}\n")
        self.stop_reruns_after(lambda: (src / "helper.rs").write_text("broken!!\n"))

    def test_editor_state_never_reruns_the_gate(self) -> None:
        self.assertIsNone(self.p.run("claude", "stop"))
        self.p.green(False)
        for rel in (".idea/workspace.xml", ".vscode/settings.json", ".DS_Store", "crates/server-core/src/.DS_Store"):
            (self.p.root / rel).parent.mkdir(parents=True, exist_ok=True)
            (self.p.root / rel).write_text("x\n")
        self.assertIsNone(self.p.run("claude", "stop"))

    def test_paths_with_a_tilde_are_checked_as_written_and_in_the_home_directory(self) -> None:
        # Codex writes `~x/` and `~/` as directories of these names: the rest of the patch is checked.
        for path in ("~x/notes.md", "~/notes.md"):
            patch = f"*** Begin Patch\n*** Add File: {path}\n+n\n*** Update File: crates/server-core/src/spec.rs\n@@\n-// P1\n+// P2\n*** End Patch\n"
            self.assertEqual(self.p.run("codex", "pre-tool", tool("apply_patch", command=patch))["hookSpecificOutput"]["permissionDecision"], "deny", path)
        # Written as is, `~/..` is the project itself.
        patch = "*** Begin Patch\n*** Update File: ~/../crates/server-core/src/spec.rs\n@@\n-// P1\n+// P2\n*** End Patch\n"
        self.assertEqual(self.p.run("codex", "pre-tool", tool("apply_patch", command=patch))["hookSpecificOutput"]["permissionDecision"], "deny")
        # An agent that expands `~` writes in the home directory (here the project's parent).
        self.p.env["HOME"] = str(self.p.root.parent)
        self.ask(tool("Write", file_path="~/proj/scripts/verify.sh", content=""))
        self.ask(tool("Edit", file_path="~/proj/scripts/verify.sh", old_string="echo", new_string="true"))

    def test_links_count_by_their_target_and_loops_resolve(self) -> None:
        src = self.p.root / "crates/server-core/src"
        (src / "alias.rs").symlink_to("spec.rs")
        (self.p.root / "loop").symlink_to("loop")
        for path in (str(src / "alias.rs"), str(self.p.root / "loop/../crates/server-core/src/spec.rs")):
            out = self.p.run("claude", "pre-tool", tool("Write", file_path=path, content=""))
            self.assertEqual(out["hookSpecificOutput"]["permissionDecision"], "ask", path)

    def test_stop_still_checks_with_a_dangling_link_or_bytes_that_are_not_utf8(self) -> None:
        (self.p.root / "crates/server-core/src/gone.rs").symlink_to("missing.rs")
        (self.p.root / "scripts/verify.sh").write_text("printf 'bad \\377 byte\\n'; exit 1\n")
        out = self.p.run("claude", "stop")
        self.assertEqual(out["decision"], "block")
        self.assertIn("bad \ufffd byte", out["reason"])


class Commands(Base):
    """`zdack verify` and `zdack doctor`, run in the project through its dev shell."""

    def setUp(self) -> None:
        super().setUp()
        shell = self.p.bin / "devshell"
        shell.write_text('#!/bin/sh\necho "devshell $*" >> "$ZDACK_TEST_LOG"\nexec "$@"\n')
        shell.chmod(0o755)
        (self.p.root / "zdack.toml").write_text(f'[zdack]\nversion = "{INSTALLED}"\ndev-shell = ["devshell"]\n')
        (self.p.root / "scripts/verify.sh").write_text('echo "verify $*"; exit 3\n')
        # cargo and its subcommands: each one present unless named in $ZDACK_TEST_MISSING.
        (self.p.bin / "cargo").write_text(
            '#!/bin/sh\ncase " $ZDACK_TEST_MISSING " in *" ${1#--} "*) exit 1;; esac\necho "cargo-$1 1.0"\n'
        )
        tool_stub = self.p.bin / "wasm-tools"
        tool_stub.write_text('#!/bin/sh\necho "$(basename "$0") 1.0"\n')
        tool_stub.chmod(0o755)

    def zdack(self, *args: str, cwd: Path | None = None, missing: str = "") -> subprocess.CompletedProcess:
        env = {
            **os.environ,
            "PATH": f"{self.p.bin}{os.pathsep}{os.environ['PATH']}",
            "ZDACK_TEST_LOG": str(self.p.bin / "log"),
            "ZDACK_TEST_MISSING": missing,
        }
        return subprocess.run([CLI, *args], capture_output=True, text=True, env=env, cwd=cwd or self.p.root / "crates", check=False)

    def test_verify_runs_in_the_dev_shell_with_the_arguments_and_exit_code(self) -> None:
        result = self.zdack("verify", "--quick", "a b")
        self.assertEqual((result.returncode, result.stdout), (3, "verify --quick a b\n"), result.stderr)
        self.assertEqual(self.p.cargo_calls(), ["devshell bash scripts/verify.sh --quick a b"])

    def test_verify_outside_a_project_is_a_usage_error(self) -> None:
        (self.p.root / "zdack.toml").unlink()
        result = self.zdack("verify")
        self.assertEqual(result.returncode, 2)
        self.assertIn("not a zdack project", result.stderr)

    def test_doctor_counts_only_what_the_everyday_checks_need(self) -> None:
        self.p.approve_all("")
        result = self.zdack("doctor", missing="mutants nextest kani")
        self.assertEqual(result.returncode, 0, result.stdout)
        self.assertIn("cargo-mutants", result.stdout)
        self.assertNotIn("pnpm", result.stdout)  # no web shell, no web tools
        self.assertTrue(self.p.cargo_calls()[0].startswith("devshell bash -c"), self.p.cargo_calls())
        result = self.zdack("doctor", missing="version")
        self.assertEqual(result.returncode, 1, result.stdout)
        self.assertIn("cargo          missing", result.stdout)

    def test_doctor_lists_the_web_tools_for_a_web_shell(self) -> None:
        (self.p.root / "apps/web").mkdir(parents=True)
        self.assertIn("pnpm", self.zdack("doctor").stdout)

    def test_doctor_refuses_a_project_newer_than_the_binary(self) -> None:
        (self.p.root / "zdack.toml").write_text('[zdack]\nversion = "999.0.0"\n')
        result = self.zdack("doctor")
        self.assertEqual(result.returncode, 1, result.stdout)
        self.assertIn("newer than this binary", result.stdout)


APPROVED = textwrap.dedent(
    """\
    /// P1 – Only the owner deletes.
    pub fn owner_deletes(ok: bool) -> Verdict {
        Verdict::of(ok)
    }

    /// P2 – Nothing is lost.
    pub fn nothing_lost(ok: bool) -> Verdict {
        Verdict::of(ok)
    }

    pub fn judge_step(ok: bool) -> [(Verdict, &'static str); 2] {
        [
            (owner_deletes(ok), "P1 owner_deletes"),
            (nothing_lost(ok), "P2 nothing_lost"),
        ]
    }
    """
)
NEW_PROPERTY = APPROVED.replace("; 2]", "; 3]").replace(
    '"P2 nothing_lost"),\n', '"P2 nothing_lost"),\n        (brand_new(ok), "F1 brand_new"),\n'
) + "\n/// F1 – It works.\npub fn brand_new(ok: bool) -> Verdict {\n    Verdict::of(ok)\n}\n"


def weaker(name: str, text: str = APPROVED) -> str:
    head = f"pub fn {name}(ok: bool) -> Verdict {{\n"
    assert head in text
    return text.replace(head, head + "    if !ok { return Verdict::NotApplicable; }\n")


class ApprovedSpec(Base):
    """Once the user approved a spec: a question only when an approved item changes."""

    def setUp(self) -> None:
        super().setUp()
        self.p.approve_all(APPROVED)

    def write(self, harness: str, text: str, path: str | None = None) -> dict | None:
        return self.p.run(harness, "pre-tool", tool("Write", file_path=path or self.spec, content=text))

    def assertDenied(self, answer: dict | None, *parts: str) -> None:
        text = json.dumps(answer)
        self.assertIn('"deny"', text)
        for part in parts:
            self.assertIn(part, text)

    def test_a_new_property_is_no_question_in_any_agent(self) -> None:
        for harness in HARNESSES:
            self.assertIsNone(self.write(harness, NEW_PROPERTY), harness)

    def test_a_weaker_property_is_refused_in_every_agent(self) -> None:
        for harness in HARNESSES:
            self.assertDenied(self.write(harness, weaker("owner_deletes")), "P1", "changed", "zdack approve")

    def test_an_approval_covers_exactly_the_items_shown_and_all_of_them(self) -> None:
        first, both = weaker("owner_deletes"), weaker("nothing_lost", weaker("owner_deletes"))
        self.write("claude", first)
        self.write("claude", weaker("nothing_lost"))
        answer = self.p.run("claude", "prompt", {"prompt": "zdack approve"})
        self.assertIn("fn owner_deletes", answer["systemMessage"])
        self.assertIn("fn nothing_lost", answer["systemMessage"])
        self.assertIsNone(self.write("claude", first), "one at a time")
        Path(self.spec).write_text(first)
        self.assertIsNone(self.write("claude", both))
        other = both.replace("if !ok { return Verdict::NotApplicable; }", "return Verdict::Holds;", 1)
        self.assertDenied(self.write("claude", other), "P1")

    def test_approving_the_spec_opens_no_rule_file(self) -> None:
        self.write("codex", weaker("owner_deletes"))
        self.p.run("codex", "prompt", {"prompt": "zdack approve"})
        rule = tool("Write", file_path=str(self.p.root / "deny.toml"), content="")
        self.assertDenied(self.p.run("codex", "pre-tool", rule), "RULE")
        # And approving a rule approves no spec item.
        self.p.run("codex", "prompt", {"prompt": "zdack approve"})
        self.assertIsNone(self.p.run("codex", "pre-tool", rule))
        self.assertDenied(self.write("codex", weaker("nothing_lost")), "P2")

    def test_nothing_but_the_edit_tools_writes_the_spec(self) -> None:
        for command in (f"sed -i s/ok/true/ {SPEC}", f"git checkout HEAD~1 -- {SPEC}", "rm -rf .zdack",
                        f"cp /tmp/x .zdack/approved/{SPEC}", "echo 'mode = \"draft\"' >> zdack.toml"):
            for harness in ("claude", "codex"):
                self.p.run(harness, "prompt", {"prompt": "zdack approve"})
                self.assertDenied(self.p.run(harness, "pre-tool", tool("Bash", command=command)), "NOT run")

    def test_deleting_moving_and_unreadable_specs(self) -> None:
        patch = f"*** Begin Patch\n*** Delete File: {SPEC}\n*** End Patch\n"
        self.assertDenied(self.p.run("codex", "pre-tool", tool("apply_patch", command=patch)), "removed: the whole file")
        self.assertDenied(self.write("claude", "fn ("), "does not parse")
        unknown = tool("Edit", file_path=self.spec, old_string="not there", new_string="x")
        self.assertDenied(self.p.run("claude", "pre-tool", unknown), "not known")
        other = str(self.p.root / "crates/other/src/spec.rs")
        self.assertDenied(self.write("claude", APPROVED, other), "new: the whole file")

    def test_the_agent_never_writes_the_approved_copy_or_the_mode(self) -> None:
        copy = str(self.p.root / ".zdack/approved" / SPEC)
        toml = self.p.root / "zdack.toml"
        draft = "[zdack]\nmode = \"draft\"\n" + toml.read_text()
        for harness in HARNESSES:
            self.p.run(harness, "prompt", {"prompt": "zdack approve"})
            self.assertDenied(self.write(harness, weaker("owner_deletes"), copy), "managed by the zdack hooks")
            self.assertDenied(self.write(harness, draft, str(toml)), "Only the user switches the mode")

    def test_only_the_whole_message_switches_the_mode(self) -> None:
        toml = self.p.root / "zdack.toml"
        for text in ("do not send zdack draft yet", "zdack drafts", "zdack: zdack draft"):
            self.p.run("claude", "prompt", {"prompt": text})
            self.assertNotIn("mode", toml.read_text(), text)
        for harness in HARNESSES:
            self.assertIn("DRAFT", json.dumps(self.p.run(harness, "prompt", {"prompt": " `zdack draft` \n"})))
            self.assertIn('[zdack]\nmode = "draft"\n', toml.read_text())
            self.p.run(harness, "prompt", {"prompt": "zdack draft"})
            self.assertEqual(toml.read_text().count("mode"), 1)
            self.p.run(harness, "prompt", {"prompt": "Zdack promote"})
            self.assertNotIn("mode", toml.read_text())

    def test_a_new_property_joins_what_is_approved_once_the_gate_is_green(self) -> None:
        Path(self.spec).write_text(NEW_PROPERTY)
        self.p.green(False)
        self.p.run("claude", "stop")
        self.assertEqual(self.p.approved(), APPROVED)
        self.p.green(True)
        self.assertIsNone(self.p.run("claude", "stop"))
        self.assertEqual(self.p.approved(), NEW_PROPERTY)
        self.assertIn("F1 – It works.", (self.p.root / ".zdack/approved/UNREVIEWED.md").read_text())
        self.assertDenied(self.write("claude", weaker("brand_new", NEW_PROPERTY)), "F1")
        self.p.run("claude", "prompt", {"prompt": "zdack promote"})
        self.assertFalse((self.p.root / ".zdack/approved/UNREVIEWED.md").exists())

    def test_a_weaker_spec_on_disk_never_becomes_the_approved_one(self) -> None:
        Path(self.spec).write_text(weaker("owner_deletes", NEW_PROPERTY))
        self.p.run("claude", "stop")
        self.assertEqual(self.p.approved(), APPROVED)

    def test_promote_changes_nothing_while_a_spec_does_not_parse(self) -> None:
        self.p.run("claude", "prompt", {"prompt": "zdack draft"})
        Path(self.spec).write_text("fn (")
        self.assertIn("changed nothing", json.dumps(self.p.run("claude", "prompt", {"prompt": "zdack promote"})))
        self.assertEqual(self.p.approved(), APPROVED)
        self.assertIn("draft", (self.p.root / "zdack.toml").read_text())

    def test_a_draft_protects_what_was_approved(self) -> None:
        self.p.run("claude", "prompt", {"prompt": "zdack draft"})
        self.assertDenied(self.write("claude", weaker("owner_deletes")), "P1")
        self.assertIsNone(self.write("claude", NEW_PROPERTY + "\npub struct Fresh(u8);\n"))
        self.assertIsNone(self.write("claude", "pub struct Any;\n", str(self.p.root / "crates/other/src/spec.rs")))
        rule = tool("Write", file_path=str(self.p.root / "deny.toml"), content="")
        self.assertIn('"ask"', json.dumps(self.p.run("claude", "pre-tool", rule)), "rule files stay protected")

    def test_an_unknown_mode_is_never_taken_for_a_draft(self) -> None:
        toml = self.p.root / "zdack.toml"
        toml.write_text('[zdack]\nmode = "drafty"\n')
        self.assertDenied(self.write("claude", NEW_PROPERTY), "is not a mode")
        self.assertIn("is not a mode", json.dumps(self.p.run("claude", "session-start")))


LOGIC = textwrap.dedent(
    """\
    #[cfg_attr(kani, kani::requires(id != u32::MAX))]
    #[cfg_attr(kani, kani::ensures(|after: &u32| *after > id
        && *after <= id + 1))]
    pub fn advance(id: u32) -> u32 {
        id.saturating_add(1)
    }
    """
)
WEAKER = LOGIC.replace("\n    && *after <= id + 1", "")


class Contracts(Base):
    """Contracts stand at the functions, and are protected like the spec; the code beside them is not."""

    def setUp(self) -> None:
        super().setUp()
        Path(self.logic).write_text(LOGIC)
        self.p.approve_all(APPROVED)

    def edit(self, text: str, harness: str = "claude", path: str | None = None) -> str:
        return json.dumps(self.p.run(harness, "pre-tool", tool("Write", file_path=path or self.logic, content=text)))

    def test_weakening_or_deleting_a_contract_asks_in_every_agent(self) -> None:
        for harness in HARNESSES:
            for text, what in ((WEAKER, "changed"), (LOGIC.split("\n", 3)[3], "removed"), ("", "removed")):
                answer = self.edit(text, harness)
                self.assertIn('"deny"', answer)
                self.assertIn(f"{what}: the contract of `advance`: a CONTRACT (crates/server-core/src/logic.rs)", answer)

    def test_code_and_layout_are_free(self) -> None:
        for text in (LOGIC.replace("id.saturating_add(1)", "id.wrapping_add(1)"), LOGIC.replace("\n    &&", " &&"), LOGIC + "fn g() {}\n"):
            self.assertEqual(self.edit(text), "null")

    def test_a_new_contract_asks_and_a_draft_records_it(self) -> None:
        new = LOGIC + "#[kani::ensures(|x: &bool| *x)]\nfn g() -> bool { true }\n"
        self.assertIn("new: the contract of `g`", self.edit(new))
        self.p.run("claude", "prompt", {"prompt": "zdack draft"})
        self.assertEqual(self.edit(new), "null")
        self.assertIn("changed", self.edit(WEAKER))

    def test_an_approval_covers_exactly_the_contract_shown(self) -> None:
        self.edit(WEAKER)
        self.p.run("claude", "prompt", {"prompt": "zdack approve"})
        self.assertEqual(self.edit(WEAKER), "null")
        self.assertIn('"deny"', self.edit(WEAKER.replace("*after > id", "true")))
        Path(self.logic).write_text(WEAKER)
        self.assertIn('"deny"', self.edit(LOGIC), "the old one is no longer what is approved")

    def test_moving_the_file_and_patches(self) -> None:
        rel = "crates/server-core/src/logic.rs"
        move = f"*** Begin Patch\n*** Update File: {rel}\n*** Move to: crates/server-core/src/other.rs\n@@\n-pub fn advance(id: u32) -> u32 {{\n+pub fn advance(id: u32) -> u32 {{\n*** End Patch\n"
        weaken = f"*** Begin Patch\n*** Update File: {rel}\n@@\n-#[cfg_attr(kani, kani::requires(id != u32::MAX))]\n+#[cfg_attr(kani, kani::requires(false))]\n*** End Patch\n"
        code = f"*** Begin Patch\n*** Update File: {rel}\n@@\n-    id.saturating_add(1)\n+    id + 1\n*** End Patch\n"
        for patch in (move, weaken):
            self.assertIn("a CONTRACT", json.dumps(self.p.run("codex", "pre-tool", tool("apply_patch", command=patch))))
        self.assertIsNone(self.p.run("codex", "pre-tool", tool("apply_patch", command=code)))

    def test_unknown_unreadable_and_shell_writes_are_refused(self) -> None:
        unknown = tool("Edit", file_path=self.logic, old_string="not there", new_string="x")
        self.assertIn("is not known", json.dumps(self.p.run("claude", "pre-tool", unknown)))
        self.assertIn("does not parse", self.edit(LOGIC + "fn ("))
        for command in ("sed -i s/id/x/ crates/server-core/src/logic.rs", "cd crates/server-core/src && cp /tmp/x logic.rs"):
            self.assertIn("NOT run", json.dumps(self.p.run("claude", "pre-tool", tool("Bash", command=command))))
        for command in ("cat crates/server-core/src/logic.rs", "sed -i s/a/b/ crates/server-core/src/other.rs"):
            self.assertIsNone(self.p.run("claude", "pre-tool", tool("Bash", command=command)), command)

    def test_before_anything_is_approved_claude_asks_about_the_file(self) -> None:
        shutil.rmtree(self.p.root / ".zdack")
        self.assertIn('"ask"', self.edit(WEAKER))
        self.assertEqual(self.edit(LOGIC + "fn g() {}\n"), "null")

    def test_spec_check_sees_a_contract_weakened_behind_the_hooks_back(self) -> None:
        Path(self.logic).write_text(WEAKER)
        result = subprocess.run([CLI, "spec", "check"], cwd=self.p.root, capture_output=True, text=True, check=False)
        self.assertEqual(result.returncode, 1)
        self.assertIn("changed: the contract of `advance`", result.stdout)


class NewDraft(Base):
    """A draft nothing is approved in: the spec is the agent's to write."""

    def test_the_spec_is_free_and_the_rules_are_not(self) -> None:
        toml = self.p.root / "zdack.toml"
        toml.write_text('[zdack]\nmode = "draft"\n' + toml.read_text())
        for harness in HARNESSES:
            for text in ("pub struct Any;\n", "fn ("):
                self.assertIsNone(self.p.run(harness, "pre-tool", tool("Write", file_path=self.spec, content=text)))
            self.assertIsNone(self.p.run(harness, "pre-tool", tool("Bash", command=f"sed -i s/a/b/ {SPEC}")))
            for command in (f"cp {SPEC} deny.toml", "echo x > scripts/verify.sh", f"rm {SPEC} clippy.toml"):
                answer = json.dumps(self.p.run(harness, "pre-tool", tool("Bash", command=command)))
                self.assertRegex(answer, '"(ask|deny)"', command)
        self.assertIn("UNREVIEWED SPECIFICATION", json.dumps(self.p.run("claude", "session-start")))

    def test_spec_check(self) -> None:
        def check() -> subprocess.CompletedProcess:
            return subprocess.run([CLI, "spec", "check"], cwd=self.p.root, capture_output=True, text=True, check=False)

        self.assertEqual(check().returncode, 1, "nothing approved, no draft")
        Path(self.spec).write_text(APPROVED)
        self.p.run("claude", "prompt", {"prompt": "zdack draft"})
        (self.p.root / "assumptions.md").write_text("- P1: guests cannot delete\n")
        result = check()
        self.assertEqual(result.returncode, 0)
        self.assertRegex(result.stdout, r"P1 – Only the owner deletes\. \(fn owner_deletes\)\n")
        self.assertRegex(result.stdout, r"P2 .*\[not in assumptions\.md\]")
        self.p.run("claude", "prompt", {"prompt": "zdack promote"})
        self.assertEqual(check().returncode, 0)
        Path(self.spec).write_text(weaker("owner_deletes"))
        result = check()
        self.assertEqual(result.returncode, 1)
        self.assertIn("changed: P1", result.stdout)
        Path(self.spec).unlink()
        self.assertIn("removed: the whole file", check().stdout)


if __name__ == "__main__":
    unittest.main()
