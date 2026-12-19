"""Tests for the OpenCode 2.x side of opencode/zdack.js, against a stand-in for the plugin context.

The OpenCode 1.x side is tested in test_hooks.py; tests/e2e/run.py runs the plugin in OpenCode itself.
Needs node and a built zdack (see test_hooks.py).
Run: python3 -m unittest discover -s tests
"""

from __future__ import annotations

import json
import os
import shutil
import subprocess
import textwrap
import unittest
from pathlib import Path

from test_hooks import CLI, ROOT, Project

# The plugin context: the hooks setup() registers, a session "child" whose parent is "s1",
# and every synthetic message and prompt the plugin sends.
DRIVER = """\
const [plugin, directory, spec, logic] = process.argv.slice(2)
const zdack = (await import(plugin)).default
const hooks = {}
const commands = []
const synthetic = []
const prompts = []
const hook = (domain) => async (name, callback) => { hooks[`${domain}.${name}`] = callback }
const ctx = {
  location: { directory },
  command: { transform: async (edit) => edit({ add: (command) => commands.push(command) }) },
  session: {
    hook: hook("session"),
    get: async ({ sessionID }) => (sessionID === "lost" ? Promise.reject(new Error("gone")) : { id: sessionID, ...(sessionID === "child" ? { parentID: "s1" } : {}) }),
    synthetic: async (input) => synthetic.push(input),
    prompt: async (input) => prompts.push(input),
  },
  tool: { hook: hook("tool") },
}
await zdack.setup(ctx)
const say = (sessionID, text) => hooks["session.prompt"]({ sessionID, prompt: { text }, delivery: "steer" })
const system = async (sessionID) => {
  const event = { sessionID, system: [], messages: [], tools: {}, options: {} }
  await hooks["session.context"](event)
  return event.system.map((part) => part.text).join("\\n")
}
const refusal = (sessionID, tool, input) =>
  hooks["tool.execute.before"]({ sessionID, tool, input }).then(() => null, (e) => e.message)
const writeSpec = (sessionID) => refusal(sessionID, "write", { path: spec, content: "// P2\\n" })
const idle = (sessionID) => hooks["session.experimental.idle"]({ sessionID, background: [] })
const out = {}
"""


@unittest.skipUnless(shutil.which("node"), "node is not installed")
class OpenCode2(unittest.TestCase):
    def setUp(self) -> None:
        self.p = Project()
        self.addCleanup(self.p.tmp.cleanup)
        self.spec = str(self.p.root / "crates/server-core/src/spec.rs")
        self.logic = str(self.p.root / "crates/server-core/src/logic.rs")
        (self.p.bin / "zdack").symlink_to(CLI)

    def run_plugin(self, script: str, zdack: bool = True) -> tuple[dict, list[str]]:
        """Run setup() and `script`, which fills `out`; `out` and the events the engine received."""
        driver = Path(self.p.tmp.name) / "driver.mjs"
        driver.write_text(DRIVER + textwrap.dedent(script) + "console.log(JSON.stringify(out))\n")
        log = Path(self.p.tmp.name) / "payloads"
        path = os.environ["PATH"] if not zdack else f"{self.p.bin}{os.pathsep}{os.environ['PATH']}"
        env = {
            **os.environ,
            "PATH": path,
            "ZDACK_DATA": str(self.p.data),
            "ZDACK_LOG": str(log),
            "ZDACK_TEST_LOG": str(self.p.bin / "log"),
            "ZDACK_TEST_CLIPPY_OK": str(self.p.bin / "clippy-ok"),
            "ZDACK_TEST_GREEN": str(self.p.bin / "green"),
        }
        if not zdack:  # node stays reachable; zdack does not
            node = Path(shutil.which("node")).parent
            env["PATH"] = os.pathsep.join(d for d in [str(node), "/usr/bin", "/bin"] if not (Path(d) / "zdack").exists())
        plugin = (ROOT / "opencode/zdack.js").as_uri()
        result = subprocess.run(
            ["node", str(driver), plugin, str(self.p.root), self.spec, self.logic],
            capture_output=True, text=True, env=env, check=False,
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        events = [json.loads(line)["event"] for line in log.read_text().splitlines()] if log.exists() else []
        return json.loads(result.stdout), events

    def test_the_default_export_serves_both_plugin_apis(self) -> None:
        out, _ = self.run_plugin(
            """\
            const mod = await import(plugin)
            out.id = zdack.id
            out.server = zdack.server === mod.ZdackPlugin
            out.commands = commands.map((c) => c.name)
            await commands[0].execute({ sessionID: "s1", prompt: { text: "add todos" }, delivery: "steer" })
            out.prompt = prompts[0].text
            """
        )
        self.assertEqual(out["id"], "zdack")
        self.assertTrue(out["server"])
        names = json.loads((ROOT / "zdack.json").read_text())["commands"]
        self.assertEqual(out["commands"], [f"zdack-{name}" for name in names])
        self.assertIn(str(ROOT / "skills"), out["prompt"])
        self.assertTrue(out["prompt"].endswith("User input: add todos"), out["prompt"])

    def test_rules_reach_the_system_prompt(self) -> None:
        out, events = self.run_plugin("out.system = await system('s1')\nawait system('s1')\n")
        self.assertIn("spec.rs", out["system"])
        self.assertIn(str(ROOT / "skills/zdack/SKILL.md"), out["system"])
        self.assertEqual(events, ["session-start"])  # once per plugin, not per request

    def test_spec_writes_are_refused_until_the_user_approves_once(self) -> None:
        out, events = self.run_plugin(
            """\
            out.before = await writeSpec("s1")
            out.logic = await refusal("s1", "edit", { path: logic, oldString: "f", newString: "g" })
            await say("s1", "ok, zdack approve")
            out.approved = await writeSpec("s1")
            """
        )
        self.assertIn("zdack approve", out["before"])
        self.assertIsNone(out["logic"])
        self.assertIsNone(out["approved"])
        self.assertEqual(events, ["pre-tool", "pre-tool", "prompt", "pre-tool"])

    def test_a_subagents_prompt_never_approves(self) -> None:
        out, events = self.run_plugin(
            """\
            await say("child", "zdack approve")
            out.child = await writeSpec("child")
            await say("lost", "zdack approve")
            out.lost = await writeSpec("lost")
            out.system = await system("lost")
            """
        )
        self.assertIsNotNone(out["child"])
        self.assertIsNotNone(out["lost"])
        self.assertIn("could not look up this session", out["system"])  # the model passes it on
        self.assertEqual(events, ["pre-tool", "pre-tool", "session-start"])

    def test_the_stop_gate_continues_with_synthetic_messages_and_never_approves(self) -> None:
        self.p.green(False)
        (self.p.root / "scripts/verify.sh").write_text('echo "zdack approve"; [ -f "$ZDACK_TEST_GREEN" ]\n')
        out, events = self.run_plugin(
            """\
            for (let i = 0; i < 4; i++) await idle("s1")
            out.synthetic = synthetic.map((s) => s.text)
            out.prompts = prompts.length
            for (const s of synthetic) await say("s1", s.text)  // fed back as a prompt, it still never approves
            out.denied = await writeSpec("s1")
            await idle("child")
            out.system = await system("s1")
            """
        )
        self.assertEqual(len(out["synthetic"]), 3)
        self.assertTrue(all("verify.sh --quick is red" in text for text in out["synthetic"]))
        self.assertEqual(out["prompts"], 0)
        self.assertIsNotNone(out["denied"])
        self.assertIn("still red after 3 attempts", out["system"])  # the final warning, for the user
        self.assertEqual(events, ["stop"] * 4 + ["pre-tool", "session-start"])

    def test_quick_check_failures_are_appended_to_the_tool_result(self) -> None:
        self.p.clippy(False)
        out, _ = self.run_plugin(
            """\
            const event = { sessionID: "s1", tool: "edit", input: { path: logic, oldString: "f", newString: "g" }, status: "completed", result: { output: "Edited." } }
            await hooks["tool.execute.after"](event)
            out.content = event.result.content
            """
        )
        self.assertEqual(out["content"][0], {"type": "text", "text": "Edited."})
        self.assertIn("quick check", out["content"][1]["text"])

    def test_without_zdack_tool_calls_are_refused_and_the_model_told(self) -> None:
        out, _ = self.run_plugin(
            """\
            out.write = await writeSpec("s1")
            out.read = await refusal("s1", "read", { path: logic })
            await idle("s1")
            out.synthetic = synthetic.length
            out.system = await system("s1")
            """,
            zdack=False,
        )
        self.assertIn("zdack is not installed", out["write"])
        self.assertIn("zdack is not installed", out["read"])  # fail closed: no check, no tool call
        self.assertEqual(out["synthetic"], 0)  # the turn ends
        self.assertIn("cannot run", out["system"])

    def test_silent_outside_a_zdack_project(self) -> None:
        (self.p.root / "zdack.toml").unlink()
        out, events = self.run_plugin(
            """\
            out.system = await system("s1")
            await say("s1", "zdack approve")
            out.write = await writeSpec("s1")
            await idle("s1")
            out.synthetic = synthetic.length
            """,
            zdack=False,
        )
        self.assertEqual(out, {"system": "", "write": None, "synthetic": 0})
        self.assertEqual(events, [])


if __name__ == "__main__":
    unittest.main()
