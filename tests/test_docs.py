"""Tests that the documentation states what the code does, where the two are kept by hand.

Run: python3 -m unittest discover -s tests
- the protected files listed in the zdack skill are exactly the ones the hook engine protects;
- the README's requirements name every tool `zdack doctor` checks;
- the zdack skill names every command zdack ships.
"""

from __future__ import annotations

import json
import re
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
HOOK = (ROOT / "cli/src/hook.rs").read_text(encoding="utf-8")
SKILL = (ROOT / "skills/zdack/SKILL.md").read_text(encoding="utf-8")
README = (ROOT / "README.md").read_text(encoding="utf-8")


def rust_strings(source: str, const: str) -> list[str]:
    """The string literals of `const <const>: … = …;` in a Rust source."""
    match = re.search(rf"^(?:pub )?const {const}\b[^=]*=(.*?);$", source, re.M | re.S)
    if match is None:
        raise AssertionError(f"const {const} not found")
    return re.findall(r'"([^"]*)"', match.group(1))


def bullet(text: str, label: str) -> str:
    """The Markdown bullet that starts with `- **<label>**`."""
    match = re.search(rf"^- \*\*{re.escape(label)}\*\*.*$", text, re.M)
    if match is None:
        raise AssertionError(f"no bullet '{label}'")
    return match.group(0)


def section(text: str, heading: str) -> str:
    """A Markdown section, from its heading to the next heading of any level."""
    match = re.search(rf"^#+ {re.escape(heading)}\n(.*?)(?=^#)", text, re.M | re.S)
    if match is None:
        raise AssertionError(f"no section '{heading}'")
    return match.group(1)


class ProtectedFiles(unittest.TestCase):
    """skills/zdack/SKILL.md, 'Protected files', against the engine (cli/src/hook.rs)."""

    def setUp(self) -> None:
        self.dirs = [d.lower() + "/" for d in rust_strings(HOOK, "RULE_DIRS")]
        names = rust_strings(HOOK, "RULE_NAMES") + rust_strings(HOOK, "VERIFY_SCRIPT") + rust_strings(HOOK, "WEB_RULES")
        # Configs matched by stem, with any extension, and tsconfig*.json (rule_name()).
        names += [stem + "*" for stem in rust_strings(HOOK, "RULE_STEMS")] + ["tsconfig*.json"]
        # The files `violations` treats by name: the spec, and Cargo.toml's lint sections.
        names += re.findall(r'\bnamed\("([^"]+)"\)', HOOK)
        # The approved copies: refused outright, whatever the user says to the agent.
        names += rust_strings((ROOT / "cli/src/baseline.rs").read_text(), "DIR")
        self.engine = {n.lower() for n in names} | set(self.dirs)
        self.listed = {n.lower() for n in re.findall(r"`([^`]+)`", bullet(SKILL, "Protected files:"))}

    def test_every_protected_name_is_listed(self) -> None:
        self.assertIn("spec.rs", self.engine)
        self.assertIn("cargo.toml", self.engine)
        self.assertEqual(sorted(self.engine - self.listed), [])

    def test_every_listed_name_is_protected(self) -> None:
        stray = [n for n in self.listed - self.engine if not any(n.startswith(d) for d in self.dirs)]
        self.assertEqual(sorted(stray), [])

    def test_every_name_the_shell_check_knows_is_listed(self) -> None:
        """The shell-write check has its own list (PROTECTED); each entry must be in the skill's."""
        pattern = re.search(r'^const PROTECTED: &str = r"\(\?i:(.*)\)";$', HOOK, re.M)
        self.assertIsNotNone(pattern)
        assert pattern is not None
        # zdack's own state is not a file the user approves: it is refused outright.
        # Regex syntax aside (character classes, groups, escapes), each entry names a listed file.
        entries = [re.sub(r"[()\\]", "", re.sub(r"\[[^\]]*\]\*", "*", e)).lower() for e in pattern.group(1).split("|") if e != "zdack-state-"]
        missing = [e for e in entries if not any(e in name for name in self.listed)]
        self.assertEqual(missing, [])


class Requirements(unittest.TestCase):
    def test_every_tool_doctor_checks_is_a_requirement(self) -> None:
        tools = re.findall(r'^\s*\("([^"]+)", "[^"]*", Need::\w+\),$', (ROOT / "cli/src/main.rs").read_text(), re.M)
        self.assertGreater(len(tools), 5)
        text = section(README, "Requirements").lower()
        self.assertEqual([t for t in tools if t.lower() not in text], [])


class Commands(unittest.TestCase):
    def test_the_zdack_skill_names_every_command(self) -> None:
        commands = json.loads((ROOT / "zdack.json").read_text())["commands"]
        steps = re.search(r"^The steps are the skills (.*)$", SKILL, re.M)
        self.assertIsNotNone(steps)
        assert steps is not None
        listed = set(re.findall(r"`([^`]+)`", steps.group(1).split(" that ship")[0]))
        self.assertEqual(sorted(set(commands) - listed), [])
        self.assertEqual([c for c in commands if f"/zdack:{c}" not in SKILL], [])


if __name__ == "__main__":
    unittest.main()
