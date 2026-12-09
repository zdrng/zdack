"""Tests for the harness-neutral hook engine, with each harness's real payload shapes.

Run: python3 -m unittest discover -s tests
Fast: `cargo` and `scripts/verify.sh` are replaced by stubs whose result each test chooses.
"""

from __future__ import annotations

import json
import os
import subprocess
import sys
import tempfile
import textwrap
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
ENGINE = ROOT / "hooks" / "zdack_hooks.py"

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
        (self.root / "scripts/verify.sh").write_text('echo verify-output; [ -f "$PWD/.green" ]\n')
        cargo = self.bin / "cargo"
        cargo.write_text('#!/bin/sh\necho "cargo $*" >> "$ZDACK_TEST_LOG"\n[ -f "$ZDACK_TEST_CLIPPY_OK" ]\n')
        cargo.chmod(0o755)
        self.green(True)
        self.clippy(True)

    def green(self, ok: bool) -> None:
        flag = self.root / ".green"
        flag.touch() if ok else flag.unlink(missing_ok=True)

    def clippy(self, ok: bool) -> None:
        flag = self.bin / "clippy-ok"
        flag.touch() if ok else flag.unlink(missing_ok=True)

    def run(self, harness: str, event: str, payload: dict | None = None) -> dict | None:
        payload = {"cwd": str(self.root), "session_id": "s1", **(payload or {})}
        env = {
            **os.environ,
            "PATH": f"{self.bin}{os.pathsep}{os.environ['PATH']}",
            "ZDACK_DATA": str(self.data),
            "ZDACK_TEST_LOG": str(self.bin / "log"),
            "ZDACK_TEST_CLIPPY_OK": str(self.bin / "clippy-ok"),
        }
        result = subprocess.run(
            [sys.executable, str(ENGINE), harness, event],
            input=json.dumps(payload),
            capture_output=True,
            text=True,
            env=env,
            check=False,
        )
        assert result.returncode == 0, result.stderr
        return json.loads(result.stdout) if result.stdout.strip() else None

    def cargo_calls(self) -> list[str]:
        log = self.bin / "log"
        return log.read_text().splitlines() if log.exists() else []


def tool(name: str, **tool_input) -> dict:
    return {"tool_name": name, "tool_input": tool_input}


class Base(unittest.TestCase):
    def setUp(self) -> None:
        self.p = Project()
        self.addCleanup(self.p.tmp.cleanup)
        self.spec = str(self.p.root / "crates/server-core/src/spec.rs")
        self.logic = str(self.p.root / "crates/server-core/src/logic.rs")


class Inactive(Base):
    def test_every_hook_is_silent_outside_a_zdack_project(self) -> None:
        (self.p.root / "zdack.toml").unlink()
        for harness in ("claude", "codex", "gemini", "vibe", "opencode"):
            for event in ("session-start", "prompt", "pre-tool", "post-tool", "stop"):
                payload = {**tool("Write", file_path=self.spec, content=""), "prompt": "zdack approve"}
                self.assertIsNone(self.p.run(harness, event, payload), (harness, event))

    def test_bad_arguments_exit_with_usage(self) -> None:
        result = subprocess.run([sys.executable, str(ENGINE), "cursor", "stop"], capture_output=True, text=True, check=False)
        self.assertEqual(result.returncode, 2)


class SessionStart(Base):
    def test_rules_in_each_protocol(self) -> None:
        for harness in ("claude", "codex", "gemini"):
            out = self.p.run(harness, "session-start")
            self.assertIn("spec.rs", out["hookSpecificOutput"]["additionalContext"])
        self.assertIn("spec.rs", self.p.run("vibe", "session-start")["hook_specific_output"]["additional_context"])
        self.assertIn("spec.rs", self.p.run("opencode", "session-start")["context"])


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

    def test_the_hook_state_is_never_writable(self) -> None:
        state = str(self.p.data / "zdack-state-s1.json")
        out = self.p.run("claude", "pre-tool", tool("Write", file_path=state, content="{}"))
        self.assertEqual(out["hookSpecificOutput"]["permissionDecision"], "deny")
        out = self.p.run("codex", "pre-tool", tool("Bash", command=f"echo '{{}}' > {state}"))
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
        self.assertIsNone(self.p.run("opencode", "stop"))
        self.assertEqual(self.p.run("opencode", "stop")["continue"][:6], "zdack:")

    def test_gemini_round_trip(self) -> None:
        edit = {**self.edit(), "tool_name": "replace"}
        self.assertIsNotNone(self.p.run("gemini", "pre-tool", edit))
        out = self.p.run("gemini", "prompt", {"prompt": "zdack approve"})
        self.assertEqual(out["hookSpecificOutput"]["hookEventName"], "BeforeAgent")
        self.assertIsNone(self.p.run("gemini", "pre-tool", edit))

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

    def test_green_is_remembered_until_a_file_changes(self) -> None:
        self.assertIsNone(self.p.run("claude", "stop"))
        self.p.green(False)
        self.assertIsNone(self.p.run("claude", "stop"))  # same fingerprint: not rerun
        Path(self.logic).write_text("pub fn changed() {}\n")
        self.assertIsNotNone(self.p.run("claude", "stop"))


if __name__ == "__main__":
    unittest.main()
