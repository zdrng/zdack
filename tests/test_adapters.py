"""Tests for the hook commands scripts/build.py generates for each agent.

Run: python3 -m unittest discover -s tests
Each command must run `zdack hook --expect-version <version> <agent> <event>` with its stdin, pass
exit codes 0 and 2 through, and fail visibly (one sentence on stderr) when zdack is missing or fails
otherwise: with exit code 2 at pre-tool, where the agents block on it, and never in a way that
blocks every prompt or every end of a turn.
"""

from __future__ import annotations

import json
import os
import re
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
VERSION = json.loads((ROOT / "zdack.json").read_text())["version"]
SH = shutil.which("sh")


def json_commands(rel: str, key: str) -> list[str]:
    hooks = json.loads((ROOT / rel).read_text())["hooks"]
    found = []
    for entries in hooks.values():
        for entry in entries:
            for hook in entry.get("hooks", [entry]):
                found.append(hook[key])
    return found


def vibe_hooks() -> list[dict]:
    """[[hooks]] tables of ai.mistral.vibe/hooks.toml (tomllib is Python 3.11+, the tests run on 3.9)."""
    tables = (ROOT / "ai.mistral.vibe/hooks.toml").read_text().split("[[hooks]]")[1:]
    # Values are TOML basic strings (JSON's escapes) or booleans.
    return [{k: json.loads(v) if v.startswith('"') else v for k, v in re.findall(r"^(\w+) = (.*)$", table, re.M)}
            for table in tables]


def posix_commands() -> dict[str, list[str]]:
    return {
        "claude": json_commands("plugin/hooks/hooks.json", "command"),
        "codex": json_commands("plugin/hooks/codex-hooks.json", "command"),
        "copilot": json_commands("plugin/hooks/copilot-hooks.json", "bash"),
        "gemini": json_commands("hooks/hooks.json", "command"),
        "vibe": [hook["command"] for hook in vibe_hooks()],
    }


EVENTS = ["session-start", "prompt", "pre-tool", "post-tool", "stop"]


def event_of(command: str) -> str:
    return re.search(r"zdack hook --expect-version \S+ \S+ (\S+);", command).group(1)


def fail_code(agent: str, event: str) -> int:
    """2 blocks in Claude Code, Codex and Gemini CLI: at pre-tool always; never at prompt or stop."""
    return 1 if event in ("prompt", "stop") and agent != "copilot" else 2


class Commands(unittest.TestCase):
    def test_every_agent_runs_zdack_hook_with_the_plugin_version(self) -> None:
        for agent, commands in posix_commands().items():
            events = [re.search(rf"zdack hook --expect-version {re.escape(VERSION)} {agent} (\S+);", c) for c in commands]
            self.assertTrue(all(events), f"{agent}: {commands}")
            self.assertEqual(sorted(m.group(1) for m in events), sorted(EVENTS), agent)
        for command in json_commands("plugin/hooks/copilot-hooks.json", "powershell"):
            self.assertIn(f"zdack hook --expect-version {VERSION} copilot ", command)
            self.assertIn("exit 2", command)

    def test_vibe_guard_is_strict(self) -> None:
        # Vibe lets a tool call through when a non-strict pre_tool hook fails.
        guard = [hook for hook in vibe_hooks() if hook["type"] == "pre_tool"]
        self.assertEqual([hook.get("strict") for hook in guard], ["true"])

    def test_the_plugin_ships_no_python_engine(self) -> None:
        self.assertEqual(list((ROOT / "plugin").rglob("*.py")), [])
        for text in posix_commands().values():
            self.assertNotIn("python", " ".join(text))


@unittest.skipIf(SH is None, "needs a POSIX sh")
class Shell(unittest.TestCase):
    def setUp(self) -> None:
        self.tmp = Path(tempfile.mkdtemp(prefix="zdack-adapters-"))
        self.addCleanup(shutil.rmtree, self.tmp)
        self.bin = self.tmp / "bin"
        self.bin.mkdir()
        # The hooks run in a zdack project (a subdirectory of it, like a session cwd can be).
        self.project = self.tmp / "project"
        (self.project / "crates").mkdir(parents=True)
        (self.project / "zdack.toml").write_text("[zdack]\n")
        self.cwd = self.project / "crates"

    def run_command(self, command: str, path: str, cwd: Path | None = None) -> subprocess.CompletedProcess:
        where = cwd or self.cwd
        return subprocess.run([SH, "-c", command], input='{"cwd": "/x"}', capture_output=True, text=True,
                              env={**os.environ, "PATH": path, "PWD": str(where)}, cwd=where, check=False, timeout=30)

    def test_without_zdack_the_payloads_cwd_finds_the_project(self) -> None:
        """Mistral Vibe runs hooks in the plugin's directory: the payload's cwd names the project."""
        outside = self.tmp / "plugin-dir"
        outside.mkdir()
        # The tools the command uses, and no zdack (NixOS has none of them in /usr/bin).
        for name in ("cat", "grep", "sed"):
            (self.bin / name).symlink_to(shutil.which(name))
        payloads = [
            json.dumps({"cwd": str(self.cwd)}),
            # Another "cwd" later in the payload (a tool's argument) does not hide the session's.
            json.dumps({"cwd": str(self.cwd), "tool_input": {"cwd": str(outside)}}),
        ]
        for agent, commands in posix_commands().items():
            for command in commands:
                for payload in payloads:
                    result = subprocess.run([SH, "-c", command], input=payload, capture_output=True, text=True,
                                            env={**os.environ, "PATH": str(self.bin), "PWD": str(outside)},
                                            cwd=outside, check=False, timeout=30)
                    self.assertEqual(result.returncode, fail_code(agent, event_of(command)), f"{agent}: {payload}")
                    self.assertIn("zdack is not installed", result.stderr)

    def test_outside_a_zdack_project_a_missing_zdack_blocks_nothing(self) -> None:
        outside = self.tmp / "elsewhere"
        outside.mkdir()
        for agent, commands in posix_commands().items():
            for command in commands:
                result = self.run_command(command, str(self.bin), cwd=outside)
                self.assertEqual((result.returncode, result.stdout, result.stderr), (0, "", ""), f"{agent}: {command}")

    def stub(self, body: str) -> str:
        stub = self.bin / "zdack"
        stub.write_text(f"#!{SH}\n{body}\n")
        stub.chmod(0o755)
        return os.pathsep.join([str(self.bin), os.environ.get("PATH", "")])

    def test_without_zdack_every_hook_fails_visibly(self) -> None:
        # Only a directory without zdack, and the one sh lives in (it has no zdack either here).
        path = os.pathsep.join([str(self.bin), str(Path(SH).parent)])
        if (Path(SH).parent / "zdack").exists():
            self.skipTest("zdack is installed next to sh")
        for agent, commands in posix_commands().items():
            for command in commands:
                result = self.run_command(command, path)
                self.assertEqual(result.returncode, fail_code(agent, event_of(command)), f"{agent}: {command}")
                self.assertEqual(result.stdout, "")
                self.assertRegex(result.stderr, r"^zdack is not installed \(no zdack command on the PATH\); .*#install\n$")

    def test_with_zdack_the_hook_gets_its_arguments_and_stdin_and_0_and_2_pass_through(self) -> None:
        for code in (0, 2):
            path = self.stub(f'echo "$*"; cat; exit {code}')
            for agent, commands in posix_commands().items():
                for command in commands:
                    result = self.run_command(command, path)
                    want = code if code == 0 else fail_code(agent, event_of(command))
                    self.assertEqual(result.returncode, want, f"{agent}: {result.stderr}")
                    self.assertTrue(result.stdout.startswith(f"hook --expect-version {VERSION} {agent} "))
                    self.assertTrue(result.stdout.endswith('{"cwd": "/x"}'))
                    self.assertEqual(result.stderr, "")

    def test_any_other_exit_of_zdack_fails_visibly(self) -> None:
        # An engine error (1), a binary that cannot run (126), a panic (101), a signal (137).
        for body in ("exit 1", "exit 7", "exit 101", "exit 126", "kill -9 $$"):
            path = self.stub(body)
            for agent, commands in posix_commands().items():
                for command in commands:
                    result = self.run_command(command, path)
                    fail = fail_code(agent, event_of(command))
                    self.assertEqual(result.returncode, fail, f"{agent} {body}: {command}")
                    if body != "exit 1" or fail == 2:
                        self.assertRegex(result.stderr, r"zdack hook failed with exit code \d+, so this check did not run; .*#install\n$")

    def test_a_zdack_that_cannot_run_blocks_an_edit(self) -> None:
        path = self.stub("exit 0")
        (self.bin / "zdack").chmod(0o644)
        for commands in posix_commands().values():
            for command in commands:
                if event_of(command) == "pre-tool":
                    self.assertEqual(self.run_command(command, path).returncode, 2, command)


if __name__ == "__main__":
    unittest.main()
