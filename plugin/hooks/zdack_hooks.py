#!/usr/bin/env python3
"""zdack hooks: enforce the rules instead of only describing them.

One engine for every supported agent harness:

    python3 zdack_hooks.py <harness> <event>   (hook payload as JSON on stdin)

    harness  claude | codex | copilot | gemini | vibe | opencode
    event    session-start  inject the compact rule set, and a hint when the project's zdack
                            version (zdack.toml) differs from the installed one
             prompt         record the user's `zdack approve` (harnesses without an "ask" decision)
             pre-tool       guard the specification and the rule files
             post-tool      run clippy on the touched crate after every Rust edit
             stop           refuse to finish while `scripts/verify.sh --quick` is red (max 3 times)

The engine reads each harness's own payload, decides once, and answers in that harness's
own output protocol. Active only inside repositories that contain a `zdack.toml`; everywhere
else every hook exits without output. Standard library only. A crash never blocks the
session: it is reported on stderr and ignored (Copilot CLI denies a tool call whose
pre-tool hook exits non-zero, so for Copilot a crash exits 0).

These hooks are guard rails for a cooperative agent, not a sandbox.

Environment: ZDACK_DATA overrides where per-session state is kept (default: the plugin data
directory the agent provides, else ~/.cache/zdack). ZDACK_LOG=<file> records every payload.
"""

from __future__ import annotations

import hashlib
import json
import os
import re
import subprocess
import sys
import time
from dataclasses import dataclass, field
from pathlib import Path

# The zdack version this engine belongs to. Stamped by scripts/build.py from zdack.json.
VERSION = "0.3.0"
# A project whose zdack.toml names no version predates recorded versions: the first published one.
UNVERSIONED = "0.2.0"

HARNESSES = ("claude", "codex", "copilot", "gemini", "vibe", "opencode")
# Harnesses whose pre-tool hook can hand the decision to the user ("ask"). Gemini CLI has an
# "ask" decision too, but a headless run (`gemini -p`) then waits forever, and Copilot CLI turns
# "ask" into a bare deny whenever it cannot prompt (`copilot -p`), so both use the
# `zdack approve` flow like the others.
ASKS_NATIVELY = {"claude"}

MAX_STOP_BLOCKS = 3
OUTPUT_LINES = 60
APPROVAL_SECONDS = 30 * 60
APPROVE_PHRASE = re.compile(r"\bzdack\s+approve\b", re.IGNORECASE)
STATE_PREFIX = "zdack-state-"

RULE_FILES = {
    "zdack.toml",
    "clippy.toml",
    "deny.toml",
    "rustfmt.toml",
    "rust-toolchain.toml",
    ".cargo/mutants.toml",
    "scripts/verify.sh",
}
# A TypeScript shell's rules, wherever the shell lives: the compiler's and the linter's settings,
# the rules' teeth, the page's Content Security Policy (vite.config.ts), the browser tests'
# settings and the dependency policy (references/shell-web.md).
WEB_RULE_NAMES = {"tsconfig.json", "eslint.config.js", "vite.config.ts", "playwright.config.ts", "pnpm-workspace.yaml"}
TEETH_DIR = "teeth"
PROTECTED = (
    r"(spec\.rs|zdack\.toml|clippy\.toml|deny\.toml|rustfmt\.toml|rust-toolchain\.toml"
    r"|mutants\.toml|verify\.sh|Cargo\.toml|tsconfig\.json|eslint\.config\.js|vite\.config\.ts"
    r"|playwright\.config\.ts|pnpm-workspace\.yaml|teeth/|" + STATE_PREFIX + r")"
)
# Shell commands that WRITE to a protected file. Reading or running them is fine.
SHELL_WRITES = [
    re.compile(r">>?\s*['\"]?[^\s'\";|&]*" + PROTECTED),
    re.compile(r"\b(sed|perl)\b[^;|&]*\s-i[^;|&]*" + PROTECTED),
    re.compile(r"\b(tee|mv|cp|rm|truncate|install|ln|dd)\b[^;|&]*" + PROTECTED),
    re.compile(r"\bgit\s+(checkout|restore|apply|stash|reset)\b[^;|&]*" + PROTECTED),
    re.compile(r"\b(python3?|node|ruby|bun|deno)\b[^;|&]*" + PROTECTED + r"[^;|&]*(write|open\(|>)"),
    re.compile(r"\*\*\* (Add|Update|Delete) File:[^\n]*" + PROTECTED),
]

RUST_FILE = re.compile(r"(\.rs|/Cargo\.toml|^Cargo\.toml)$")

FALLBACK_RULES = (
    "zdack project (this repository contains a zdack.toml). Load the `zdack` skill. "
    "spec.rs and the rule files change only with the user's approval; done means "
    "scripts/verify.sh is green."
)


# ───────────────────────────── input ─────────────────────────────


@dataclass
class Hook:
    harness: str
    event: str
    data: dict
    cwd: str = ""
    session: str = "default"

    @classmethod
    def read(cls, harness: str, event: str) -> Hook:
        try:
            data = json.load(sys.stdin)
        except (json.JSONDecodeError, ValueError):
            data = {}
        if not isinstance(data, dict):
            data = {}
        if os.environ.get("ZDACK_LOG"):  # debugging aid: record every payload the harness sends
            with open(os.environ["ZDACK_LOG"], "a", encoding="utf-8") as log:
                log.write(json.dumps({"harness": harness, "event": event, "data": data}) + "\n")
        cwd = str(data.get("cwd") or os.environ.get("GEMINI_PROJECT_DIR") or os.getcwd())
        session = str(data.get("session_id") or data.get("sessionID") or data.get("sessionId") or "default")
        return cls(harness, event, data, cwd, re.sub(r"[^A-Za-z0-9_-]", "_", session)[:120])


@dataclass
class FileChange:
    """One file a tool call touches, with its content after the call when known."""

    path: str
    after: str | None = None  # None: unknown, treat conservatively
    deleted: bool = False


@dataclass
class Action:
    files: list[FileChange] = field(default_factory=list)
    command: str | None = None


def short_tool(name: str) -> str:
    """`file_system.write_file` → `write_file`, `Bash` → `bash`."""
    return name.rsplit(".", 1)[-1].lower()


WRITE_TOOLS = {"write", "write_file", "create_file", "create"}
REPLACE_TOOLS = {"edit", "replace", "str_replace", "search_replace", "str_replace_editor"}
MULTI_TOOLS = {"multiedit", "multi_edit"}
PATCH_TOOLS = {"apply_patch", "patch"}
SHELL_TOOLS = {"bash", "powershell", "run_shell_command", "shell", "exec_command", "process_start", "local_shell", "shell_command"}
# str_replace_editor (Copilot CLI) names its operation in `command`.
EDITOR_COMMANDS = {"create": "create", "str_replace": "str_replace"}


def first(ti: dict, *keys: str, default=None):
    for key in keys:
        if key in ti and ti[key] is not None:
            return ti[key]
    return default


def resolve(cwd: str, path: str) -> str:
    p = Path(path).expanduser()
    return str(p if p.is_absolute() else Path(cwd) / p)


def read_text(path: str) -> str:
    try:
        return Path(path).read_text(encoding="utf-8")
    except (OSError, UnicodeDecodeError):
        return ""


def apply_replacements(text: str, edits: list[dict]) -> str | None:
    for e in edits:
        old = str(first(e, "old_string", "oldString", "old_str", default=""))
        new = str(first(e, "new_string", "newString", "new_str", default=""))
        every = bool(first(e, "replace_all", "replaceAll", "allow_multiple", default=False))
        if old and old not in text:
            return None
        text = text.replace(old, new) if every else text.replace(old, new, 1)
    return text


def apply_patch_text(patch: str, cwd: str) -> list[FileChange]:
    """Parse the `*** Begin Patch` format (Codex, OpenCode) and compute each file's result."""
    changes: list[FileChange] = []
    current: FileChange | None = None
    hunks: list[list[str]] = []
    mode = ""

    def finish() -> None:
        if current is None:
            return
        if mode == "update" and not current.deleted:
            text: str | None = read_text(current.path)
            for hunk in hunks:
                if text is None:
                    break
                old = "\n".join(line[1:] for line in hunk if line[:1] in (" ", "-"))
                new = "\n".join(line[1:] for line in hunk if line[:1] in (" ", "+"))
                text = text.replace(old, new, 1) if old in text else None
            current.after = text
        changes.append(current)

    for line in patch.splitlines():
        header = re.match(r"\*\*\* (Add|Update|Delete) File: (.+)$", line)
        move = re.match(r"\*\*\* Move to: (.+)$", line)
        if header:
            finish()
            kind, path = header.group(1).lower(), resolve(cwd, header.group(2).strip())
            mode, hunks = kind, []
            current = FileChange(path, after="" if kind == "add" else None, deleted=kind == "delete")
        elif move and current is not None:
            changes.append(FileChange(current.path, deleted=True))
            current.path = resolve(cwd, move.group(1).strip())
        elif current is None or line.startswith("*** "):
            continue
        elif mode == "add" and line.startswith("+"):
            current.after = (current.after or "") + line[1:] + "\n"
        elif mode == "update":
            if line.startswith("@@") or not hunks:
                hunks.append([])
            if not line.startswith("@@"):
                hunks[-1].append(line)
    finish()
    return changes


def action_of(hook: Hook) -> Action | None:
    """Normalize one tool call of any harness into the files and command it touches."""
    data = hook.data
    name = str(data.get("tool_name") or data.get("tool") or data.get("toolName") or "")
    ti = data.get("tool_input") or data.get("args") or data.get("toolArgs") or {}
    if isinstance(ti, str):  # Copilot CLI passes the model's arguments as a JSON string
        try:
            parsed = json.loads(ti)
        except ValueError:
            parsed = None
        ti = parsed if isinstance(parsed, dict) else {"command": ti}
    if not isinstance(ti, dict):
        return None
    tool = short_tool(name)

    if tool == "str_replace_editor":
        operation = str(ti.get("command") or "")
        if operation == "view":
            return None
        raw = first(ti, "path", "file_path")
        if operation not in EDITOR_COMMANDS:  # insert, undo_edit: the result is unknown
            return Action([FileChange(resolve(hook.cwd, str(raw)))]) if raw else None
        tool = EDITOR_COMMANDS[operation]

    if tool in WRITE_TOOLS or tool in REPLACE_TOOLS or tool in MULTI_TOOLS:
        raw = first(ti, "file_path", "filePath", "path", "absolute_path")
        if not raw:
            return None
        path = resolve(hook.cwd, str(raw))
        if tool in WRITE_TOOLS:
            return Action([FileChange(path, after=str(first(ti, "content", "file_text", default="")))])
        edits = ti.get("edits") if tool in MULTI_TOOLS else [ti]
        after = apply_replacements(read_text(path), edits if isinstance(edits, list) else [])
        return Action([FileChange(path, after=after)])

    command = first(ti, "command", "cmd", "patch", "patchText", "input")
    if isinstance(command, list):
        command = " ".join(str(c) for c in command)
    command = str(command or "")
    if tool in PATCH_TOOLS or "*** Begin Patch" in command:
        return Action(apply_patch_text(command, hook.cwd), command if tool not in PATCH_TOOLS else None)
    if tool in SHELL_TOOLS:
        return Action([], command)
    return None


# ───────────────────────────── project ─────────────────────────────


def find_root(start: str | None) -> Path | None:
    if not start:
        return None
    path = Path(start).resolve()
    for candidate in (path, *path.parents):
        if (candidate / "zdack.toml").is_file():
            return candidate
    return None


def relative(root: Path, file_path: str) -> str | None:
    try:
        return Path(file_path).resolve().relative_to(root).as_posix()
    except ValueError:
        return None


def lint_section(text: str) -> str:
    """Everything that can weaken the rules in a Cargo.toml: lints and profiles."""
    keep, active = [], False
    for line in text.splitlines():
        stripped = line.strip()
        if stripped.startswith("["):
            active = bool(re.match(r"\[(workspace\.)?(lints|profile)", stripped))
        if active and stripped and not stripped.startswith("#"):
            keep.append(re.sub(r"\s+", " ", stripped))
    return "\n".join(keep)


INHERIT_LINTS = lint_section("[lints]\nworkspace = true")


def tail(text: str, lines: int = OUTPUT_LINES) -> str:
    return "\n".join(text.strip().splitlines()[-lines:])


VERSION_NUMBER = re.compile(r"([0-9]+)\.([0-9]+)\.([0-9]+)")


def parse_version(text: str) -> tuple[int, int, int] | None:
    """`0.3.0` → (0, 3, 0); anything else → None."""
    match = VERSION_NUMBER.fullmatch(text.strip())
    return (int(match.group(1)), int(match.group(2)), int(match.group(3))) if match else None


def zdack_entry(root: Path, key: str) -> str | None:
    """The raw value of `key` in the `[zdack]` table of the project's zdack.toml; None if absent."""
    table = ""
    for line in read_text(str(root / "zdack.toml")).splitlines():
        stripped = line.strip()
        if stripped.startswith("["):  # a table header; `[[array]]` and others never name `zdack`
            header = re.fullmatch(r"\[\s*([^\[\]]*?)\s*\](\s*#.*)?", stripped)
            table = header.group(1) if header else stripped
            continue
        entry = re.fullmatch(re.escape(key) + r"\s*=\s*(.*)", stripped)
        if table == "zdack" and entry:
            return entry.group(1).strip()
    return None


def project_version(root: Path) -> str | None:
    """The `version` of the `[zdack]` table in the project's zdack.toml, as written; None if absent."""
    value = zdack_entry(root, "version")
    if value is None:
        return None
    quoted = re.fullmatch(r"\"([^\"]*)\"(\s*#.*)?|'([^']*)'(\s*#.*)?", value)
    if not quoted:
        return value
    return quoted.group(1) if quoted.group(1) is not None else quoted.group(3)


TOML_STRING = r'"(?:[^"\\\n]|\\.)*"'
STRING_ARRAY = re.compile(r"\[\s*((?:" + TOML_STRING + r"\s*,\s*)*(?:" + TOML_STRING + r")?)\s*,?\s*\](\s*#.*)?")


class DevShellError(Exception):
    """`dev-shell` in zdack.toml is not a one-line array of double-quoted strings."""


def dev_shell(root: Path) -> list[str]:
    """The command prefix the checks run through (`[zdack] dev-shell`), e.g. `["nix", "develop", "-c"]`.

    Empty when the project sets none: the checks run in the agent's own environment. A value that
    is set but cannot be read is an error, never ignored: running the checks without the shell the
    project asked for would report tools as missing, or check with the wrong ones.
    """
    value = zdack_entry(root, "dev-shell")
    if value is None:
        return []
    match = STRING_ARRAY.fullmatch(value)
    if not match:
        raise DevShellError(f"`dev-shell = {value}` in zdack.toml is not a one-line array of double-quoted strings")
    try:
        words = json.loads("[" + match.group(1).rstrip().rstrip(",") + "]")
    except ValueError as e:
        raise DevShellError(f"`dev-shell = {value}` in zdack.toml cannot be read: {e}") from e
    if not words or not all(isinstance(w, str) and w for w in words):
        raise DevShellError(f"`dev-shell = {value}` in zdack.toml must name a command (non-empty strings)")
    return words


def command_name(harness: str, skill: str) -> str:
    """How the user starts a zdack skill in this harness."""
    if harness == "opencode":
        return f"/zdack-{skill}"
    if harness == "codex":
        return f"the `{skill}` skill of the zdack plugin"
    return f"/zdack:{skill}"


def version_hint(harness: str, root: Path) -> str | None:
    """One line when the project's zdack version differs from the installed one, else None."""
    written = project_version(root)
    shown = UNVERSIONED if written is None else written
    project, installed = parse_version(shown), parse_version(VERSION)
    upgrade = command_name(harness, "upgrade")
    if installed is None:
        return None
    if project is None:
        return (
            f"zdack {VERSION} is installed, but the version in this project's zdack.toml ({json.dumps(shown)}) "
            f'is not a version (`[zdack] version = "X.Y.Z"`): tell the user; {upgrade} asks which one it is.'
        )
    if project < installed:
        return (
            f"zdack {VERSION} is installed, this project is at {shown}: run {upgrade}. "
            "Tell the user; migrate only when they ask."
        )
    if project > installed:
        return (
            f"This project is at zdack {shown}, but only zdack {VERSION} is installed: tell the user to update "
            "the zdack plugin. Its rules, patterns and migration notes may be older than this project."
        )
    return None


def rules_text() -> str:
    for candidate in (Path(__file__).resolve().parent.parent / "rules.md", Path(__file__).resolve().parent / "rules.md"):
        if candidate.is_file():
            return candidate.read_text(encoding="utf-8").strip()
    return FALLBACK_RULES


# ───────────────────────────── state ─────────────────────────────


def data_dir() -> Path:
    base = (
        os.environ.get("ZDACK_DATA")
        or os.environ.get("CLAUDE_PLUGIN_DATA")
        or os.environ.get("COPILOT_PLUGIN_DATA")
        or os.environ.get("PLUGIN_DATA")
        or os.path.join(Path.home(), ".cache", "zdack")
    )
    path = Path(base)
    path.mkdir(parents=True, exist_ok=True)
    return path


class State:
    """Per-session state: stop attempts, last green fingerprint, pending and granted approvals."""

    def __init__(self, session: str) -> None:
        self.file = data_dir() / f"{STATE_PREFIX}{session}.json"
        try:
            self.data = json.loads(self.file.read_text(encoding="utf-8"))
        except (OSError, ValueError):
            self.data = {}

    def save(self) -> None:
        self.file.write_text(json.dumps(self.data), encoding="utf-8")

    def approved(self) -> bool:
        return float(self.data.get("approved_until", 0)) > time.time()


# ───────────────────────────── output ─────────────────────────────


def emit(obj: dict) -> None:
    print(json.dumps(obj))
    sys.exit(0)


def out_context(hook: Hook, text: str, event_name: str) -> None:
    if hook.harness == "vibe":
        emit({"hook_specific_output": {"additional_context": text}})
    if hook.harness == "opencode":
        emit({"context": text})
    if hook.harness == "copilot":
        emit({"additionalContext": text})
    emit({"hookSpecificOutput": {"hookEventName": event_name, "additionalContext": text}})


def out_deny(hook: Hook, reason: str) -> None:
    if hook.harness in ("claude", "codex"):
        emit(
            {
                "hookSpecificOutput": {
                    "hookEventName": "PreToolUse",
                    "permissionDecision": "deny",
                    "permissionDecisionReason": reason,
                }
            }
        )
    if hook.harness == "copilot":
        emit({"permissionDecision": "deny", "permissionDecisionReason": reason})
    emit({"decision": "deny", "reason": reason})


def out_ask(hook: Hook, reason: str) -> None:
    emit(
        {
            "hookSpecificOutput": {
                "hookEventName": "PreToolUse",
                "permissionDecision": "ask",
                "permissionDecisionReason": reason,
            }
        }
    )


def out_feedback(hook: Hook, text: str) -> None:
    if hook.harness in ("claude", "codex"):
        emit({"decision": "block", "reason": text})
    if hook.harness == "gemini":
        emit({"hookSpecificOutput": {"hookEventName": "AfterTool", "additionalContext": text}})
    if hook.harness == "copilot":
        emit({"additionalContext": text})
    if hook.harness == "vibe":
        emit({"hook_specific_output": {"additional_context": text}})
    emit({"feedback": text})


def out_continue(hook: Hook, text: str) -> None:
    if hook.harness in ("claude", "codex", "copilot"):
        emit({"decision": "block", "reason": text})
    if hook.harness in ("gemini", "vibe"):
        emit({"decision": "deny", "reason": text})
    emit({"continue": text})


def out_message(hook: Hook, text: str) -> None:
    if hook.harness == "vibe":
        emit({"system_message": text})
    if hook.harness == "opencode":
        emit({"message": text})
    if hook.harness == "copilot":  # no message field: exit code 2 shows stderr to the user as a warning
        print(text, file=sys.stderr)
        sys.exit(2)
    emit({"systemMessage": text})


# ───────────────────────────── guard ─────────────────────────────

SPEC = "the SPECIFICATION ({file})"
RULE = "a RULE file ({file})"


def violations(root: Path, action: Action) -> tuple[list[str], bool]:
    """What this call would change that needs approval, and whether it is forbidden outright."""
    found: list[str] = []
    for change in action.files:
        name = Path(change.path).name
        if name.startswith(STATE_PREFIX):
            return [f"zdack's own state ({name})"], True
        rel = relative(root, change.path)
        if rel is None:
            continue
        if name == "spec.rs":
            found.append(SPEC.format(file=rel))
        elif rel in RULE_FILES or name in WEB_RULE_NAMES or TEETH_DIR in Path(rel).parent.parts:
            found.append(RULE.format(file=rel))
        elif name == "Cargo.toml":
            is_new = not Path(change.path).exists()
            before = lint_section(read_text(change.path))
            after = None if change.after is None else lint_section("" if change.deleted else change.after)
            if is_new and after in ("", INHERIT_LINTS):
                continue  # a new crate that inherits the workspace lints
            if after is None or after != before:
                found.append(RULE.format(file=rel + ", lints or profile"))
    if action.command and any(p.search(action.command) for p in SHELL_WRITES):
        if STATE_PREFIX in action.command:
            return ["zdack's own state"], True
        found.append("a protected file (spec.rs, a rule file or Cargo.toml) through the shell")
    return found, False


def ask_reason(targets: list[str]) -> str:
    what = "; ".join(targets)
    if any(t.startswith("the SPECIFICATION") for t in targets):
        return (
            f"zdack: this changes {what}. Every spec change needs the user's explicit approval. "
            "Before approving: the assistant must state in plain words which property is added, "
            "changed or removed, and why."
        )
    return f"zdack: this changes {what}. Rules are never relaxed to make checks pass. Approve only if you asked for it."


def approval_reason(targets: list[str]) -> str:
    return (
        f"zdack: NOT applied. This would change {'; '.join(targets)}, which needs the user's explicit approval. "
        "Do this now: tell the user in plain words what you want to change and why (for the spec: which "
        "property is added, changed or removed). Ask them to reply with `zdack approve` if they agree, then "
        "end your turn and wait. Do not try another way to make this change. After the approval, apply "
        "exactly the change you described."
    )


# ───────────────────────────── events ─────────────────────────────


def session_start(hook: Hook) -> None:
    root = find_root(hook.cwd)
    if root is None:
        return
    hint = version_hint(hook.harness, root)
    out_context(hook, rules_text() + (f"\n\n{hint}" if hint else ""), "SessionStart")


def prompt(hook: Hook) -> None:
    root = find_root(hook.cwd)
    text = str(hook.data.get("prompt") or hook.data.get("text") or "")
    if root is None or not APPROVE_PHRASE.search(text):
        return
    state = State(hook.session)
    state.data["approved_until"] = time.time() + APPROVAL_SECONDS
    state.data.pop("pending", None)
    state.save()
    out_context(
        hook,
        "zdack: the user approved the spec or rule change you proposed. Apply exactly the change "
        "you described, nothing more. The approval ends with this turn.",
        "UserPromptSubmit" if hook.harness != "gemini" else "BeforeAgent",
    )


def pre_tool(hook: Hook) -> None:
    root = find_root(hook.cwd)
    action = action_of(hook) if root else None
    if root is None or action is None:
        return
    targets, forbidden = violations(root, action)
    if forbidden:
        out_deny(hook, f"zdack: {targets[0]} is managed by the zdack hooks and must not be changed by the agent.")
    if not targets:
        return
    if hook.harness in ASKS_NATIVELY:
        out_ask(hook, ask_reason(targets))
    state = State(hook.session)
    if state.approved():
        return
    state.data["pending"] = True
    state.save()
    out_deny(hook, approval_reason(targets))


def package_of(root: Path, file_path: Path) -> str | None:
    for directory in file_path.parents:
        manifest = directory / "Cargo.toml"
        if manifest.is_file():
            text = manifest.read_text(encoding="utf-8")
            match = re.search(r'^\s*name\s*=\s*"([^"]+)"', text, re.M)
            return match.group(1) if (match and "[package]" in text) else None
        if directory == root:
            break
    return None


def post_tool(hook: Hook) -> None:
    root = find_root(hook.cwd)
    action = action_of(hook) if root else None
    if root is None or action is None:
        return
    touched = [
        Path(c.path).resolve()
        for c in action.files
        if not c.deleted and relative(root, c.path) is not None and RUST_FILE.search(Path(c.path).as_posix())
    ]
    if not touched:
        return
    packages = {package_of(root, p) for p in touched}
    target = ["-p", packages.pop()] if len(packages) == 1 and None not in packages else ["--workspace"]
    cmd = ["cargo", "clippy", *target, "--all-targets", "--quiet", "--message-format=short", "--", "-D", "warnings"]
    try:
        result = subprocess.run([*dev_shell(root), *cmd], cwd=root, capture_output=True, text=True, timeout=280)
    except DevShellError as e:
        out_feedback(hook, f"zdack: the quick check could not run: {e}. Ask the user to fix it (zdack.toml is theirs).")
        return
    except (OSError, subprocess.TimeoutExpired) as e:
        print(f"zdack: quick check skipped ({e})", file=sys.stderr)
        return
    if result.returncode != 0:
        out_feedback(
            hook,
            f"zdack: the edit was applied, but the quick check (clippy {' '.join(target)}) failed:\n"
            f"{tail(result.stderr)}\n\nFix the cause in the code or the types. Do not silence lints.",
        )


SKIP_DIRS = {"target", ".git", "node_modules", "build", ".gradle", "mutants.out", "mutants.out.old"}


def fingerprint(root: Path) -> str:
    digest = hashlib.sha256()
    for dirpath, dirnames, filenames in os.walk(root):
        dirnames[:] = sorted(d for d in dirnames if d not in SKIP_DIRS)
        for name in sorted(filenames):
            if name.endswith((".rs", ".toml", ".sh", ".stderr", ".lock")):
                path = Path(dirpath) / name
                stat = path.stat()
                digest.update(f"{path.relative_to(root)}:{stat.st_size}:{stat.st_mtime_ns}\n".encode())
    return digest.hexdigest()


def stop(hook: Hook) -> None:
    root = find_root(hook.cwd)
    script = root / "scripts" / "verify.sh" if root else None
    if root is None or script is None or not script.is_file():
        return
    state = State(hook.session)
    waiting = bool(state.data.pop("pending", False))
    state.data.pop("approved_until", None)  # an approval lasts one turn
    if waiting:
        state.save()
        return  # the agent is waiting for `zdack approve`: let the turn end

    fp = fingerprint(root)
    if state.data.get("green") == fp:
        state.save()
        return  # nothing changed since the last green run

    try:
        cmd = [*dev_shell(root), "bash", str(script), "--quick"]
        result = subprocess.run(cmd, cwd=root, capture_output=True, text=True, timeout=880)
        ok, output = result.returncode == 0, result.stdout + result.stderr
    except DevShellError as e:
        ok, output = False, f"verify could not run: {e}. Ask the user to fix it (zdack.toml is theirs)."
    except (OSError, subprocess.TimeoutExpired) as e:
        ok, output = False, f"verify could not run: {e}"

    if ok:
        state.data.update(green=fp, blocks=0)
        state.save()
        return

    blocks = int(state.data.get("blocks", 0)) + 1
    if blocks > MAX_STOP_BLOCKS:
        state.data["blocks"] = 0
        state.save()
        out_message(
            hook,
            f"zdack: scripts/verify.sh --quick is still red after {MAX_STOP_BLOCKS} attempts. "
            "Review the failures before relying on this change.",
        )
    state.data["blocks"] = blocks
    state.save()
    out_continue(
        hook,
        f"zdack: scripts/verify.sh --quick is red (attempt {blocks}/{MAX_STOP_BLOCKS}). "
        f"You may not finish while it is red.\n\n{tail(output)}\n\n"
        "Fix the cause. Never weaken lints, tests, the spec or verify.sh to get green. "
        "If the fix needs a spec change, stop and ask the user.",
    )


EVENTS = {
    "session-start": session_start,
    "prompt": prompt,
    "pre-tool": pre_tool,
    "post-tool": post_tool,
    "stop": stop,
}


def main(argv: list[str]) -> None:
    if len(argv) != 3 or argv[1] not in HARNESSES or argv[2] not in EVENTS:
        print(f"usage: {argv[0]} {{{'|'.join(HARNESSES)}}} {{{'|'.join(EVENTS)}}}", file=sys.stderr)
        sys.exit(2)
    try:
        hook = Hook.read(argv[1], argv[2])
        EVENTS[argv[2]](hook)
    except SystemExit:
        raise
    except Exception as e:  # noqa: BLE001 – a hook bug must never block the session
        print(f"zdack hook '{argv[1]} {argv[2]}' failed: {e}", file=sys.stderr)
        sys.exit(0 if argv[1] == "copilot" else 1)


if __name__ == "__main__":
    main(sys.argv)
