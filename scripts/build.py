#!/usr/bin/env python3
"""Generate every harness adapter from the single source of truth.

    python3 scripts/build.py           write the generated files
    python3 scripts/build.py --check   fail if a generated file is missing or stale

Source of truth (edit these):
    zdack.json            name, version, description, commands
    rules.md              the compact rule set (session context, template AGENTS.md)
    skills/               the skills
    template/             the reference project
    opencode/zdack.js     the OpenCode plugin (hand-written, reads the files above at runtime)

The hooks run the `zdack` command, which the user installs and puts on the PATH; the plugin never
downloads, builds or installs it. Every generated hook command is `zdack hook --expect-version
<version> <agent> <event>`, wrapped so that a missing or failing zdack fails visibly (hook_command()).
When zdack is missing, a hook command fails visibly only in a zdack project (a zdack.toml in the
payload's cwd, the working directory, or above), so it blocks nothing in other repositories.

Stamped (one line of a source file is rewritten from zdack.json's version; --check catches drift):
    cli/Cargo.toml        version = "…"             the zdack command's version (its [package])
    cli/Cargo.lock        version = "…"             the same, in the lockfile's zdack entry
    template/zdack.toml   [zdack] version = "…"     the installed version, which /zdack:new copies
                                                    and /zdack:upgrade compares a project against

Generated (never edit by hand; committed so every harness installs straight from git):
    The repository root is a Gemini CLI extension and a Mistral Vibe plugin:
    gemini-extension.json             Gemini CLI extension
    hooks/hooks.json                  Gemini CLI hooks (fixed location)
    commands/zdack/*.toml             Gemini CLI commands (/zdack:spec …)
    plugin.json                       Agent Plugins 1.0 manifest (Mistral Vibe)
    ai.mistral.vibe/hooks.toml        Mistral Vibe hooks

    plugin/ is a self-contained Claude Code, Codex and Copilot CLI plugin (all refuse the root:
    Claude Code and Copilot CLI would read the Gemini hooks/hooks.json, Codex ignores hooks next
    to a root plugin.json):
    plugin/.claude-plugin/plugin.json, plugin/hooks/hooks.json             Claude Code
    plugin/.codex-plugin/plugin.json, plugin/hooks/codex-hooks.json        Codex
    plugin/.plugin/plugin.json, plugin/hooks/copilot-hooks.json            Copilot CLI
    plugin/{rules.md, skills/, template/}                                  copies
    .claude-plugin/marketplace.json   Claude Code and Copilot CLI marketplace -> ./plugin
    .agents/plugins/marketplace.json  Codex marketplace -> ./plugin

    template/AGENTS.md, CLAUDE.md, GEMINI.md
"""

from __future__ import annotations

import json
import re
import shutil
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
META = json.loads((ROOT / "zdack.json").read_text(encoding="utf-8"))
NAME = META["name"]
SKIP = {"target", "mutants.out", "mutants.out.old", "build", ".gradle", "node_modules", "__pycache__", ".git",
        "dist", "test-results", "playwright-report"}
# Generated inside the template (apps/web/.gitignore): never copied, wherever a build left it.
SKIP_PATHS = {Path("apps/web/src/bridge")}
GENERATED_DIRS = ["plugin", "commands"]

# Source lines that carry zdack's version: file → (pattern of the line, the line it becomes).
VERSION_LINES = {
    "cli/Cargo.toml": (r'^version = ".*"$', f'version = "{META["version"]}"'),
    "cli/Cargo.lock": (r'(?<=^name = "zdack"\n)version = ".*"$', f'version = "{META["version"]}"'),
    "template/zdack.toml": (r'^version = ".*"$', f'version = "{META["version"]}"'),
}
# The README's install lines pin the flake to the tag of zdack's version (as often as they appear).
README_PIN = (r"(?<=github:zdrng/zdack/v)\d+\.\d+\.\d+\b", META["version"])
EVENTS = ("session-start", "prompt", "pre-tool", "post-tool", "stop")
# Seconds a hook may run: clippy after an edit, verify.sh at the end of a turn.
TIMEOUT = {"session-start": 10, "prompt": 10, "pre-tool": 15, "post-tool": 300, "stop": 900}

# What a hook command prints when zdack is missing or fails before it could answer.
NOT_INSTALLED = (
    "zdack is not installed (no zdack command on the PATH); "
    f"the README explains how to install it: {META['repository']}#install"
)
FAILED = f"zdack hook failed with exit code $c, so this check did not run; see {META['repository']}#install"


def fail_code(agent: str, event: str) -> int:
    """The exit code of a hook command whose zdack is missing, of another version, or failed.

    Exit code 2 is the one Claude Code, Codex and Gemini CLI block on, so pre-tool fails closed
    with it: no check, no edit. Copilot CLI denies on any non-zero code and Mistral Vibe on any
    failure of its `strict` pre-tool hook. Session start and post-tool exit 2 too: no agent
    blocks there, and the sentence reaches the user or the agent. At prompt and stop, exit 2
    would block every prompt (Codex, Gemini CLI) or refuse the end of every turn without limit
    (Claude Code, Codex, Gemini CLI); there it is 1, a failed hook that the agent reports. Copilot
    CLI blocks neither on 2 and shows its stderr as a warning, so it keeps 2 there.
    """
    return 1 if event in ("prompt", "stop") and agent != "copilot" else 2


def hook_command(agent: str, event: str) -> str:
    """The hook command line, for the POSIX shell every agent runs it in.

    Claude Code and Codex run a hook command through a shell, Gemini CLI through bash
    (PowerShell on Windows: unsupported), Copilot CLI its `bash` entry through bash (the
    `powershell` entry is copilot_powershell()), Mistral Vibe through /bin/sh. OpenCode has no
    shell: opencode/zdack.js spawns zdack and handles a failure itself.

    zdack answers with exit code 0, or 2 on purpose (another version; Copilot's stop warning).
    Any other code (an engine error, a panic, a signal, a binary that cannot run) means the check
    did not run, and becomes fail_code() with a sentence, as does a missing zdack.
    """
    fail = fail_code(agent, event)
    on_purpose = "2" if fail == 2 else "1|2"  # the engine has already said why on stderr
    run = f"zdack hook --expect-version {META['version']} {agent} {event}"
    return (
        # zdack decides from the payload's cwd whether this is a zdack project.
        f"if command -v zdack >/dev/null 2>&1; then {run}; c=$?; "
        f"case $c in 0) exit 0;; {on_purpose}) exit {fail};; esac; "
        f'echo "{FAILED}" >&2; exit {fail}; fi; '
        # zdack is missing: fail visibly only in a zdack project, found from every cwd in the
        # payload and the working directory (Mistral Vibe runs hooks in the plugin's directory).
        # Parameter expansion walks up, so the loops end whatever the PATH holds.
        'p=$(cat 2>/dev/null); { printf "%s\\n" "$p" | grep -o \'"cwd"[[:space:]]*:[[:space:]]*"[^"]*"\' 2>/dev/null | sed \'s/.*"\\([^"]*\\)"$/\\1/\' 2>/dev/null; '
        'printf "%s\\n" "$PWD"; } | { r=0; while IFS= read -r d; do while :; do '
        f'[ -f "$d/zdack.toml" ] && r={fail}; case $d in ""|/) break;; esac; d=${{d%/*}}; done; done; '
        f'[ $r = 0 ] || echo "{NOT_INSTALLED}" >&2; exit $r; }}'
    )


def copilot_powershell(event: str) -> str:
    run = f"zdack hook --expect-version {META['version']} copilot {event}"
    return (
        f"if (-not (Get-Command zdack -ErrorAction SilentlyContinue)) {{ "
        f'[Console]::Error.WriteLine("{NOT_INSTALLED}"); exit 2 }}; '
        f"$c = 1; try {{ {run}; $c = $LASTEXITCODE }} catch {{}}; "
        f"if ($c -eq 0 -or $c -eq 2) {{ exit $c }}; "
        f'[Console]::Error.WriteLine("{FAILED}"); exit 2'
    )


def dump(obj: object) -> str:
    return json.dumps(obj, indent=2, ensure_ascii=False) + "\n"


def author() -> dict:
    return {"name": META["author"]}


# ───────────────────────────── Claude Code ─────────────────────────────


def claude_hooks() -> dict:
    def entry(event: str, matcher: str | None = None) -> list[dict]:
        hook = {
            "type": "command",
            "command": hook_command("claude", event),
            "timeout": TIMEOUT[event],
        }
        return [{**({"matcher": matcher} if matcher else {}), "hooks": [hook]}]

    return {
        "description": "zdack: rules at session start, spec and rule protection, clippy after Rust edits, verify gate before finishing",
        "hooks": {
            "SessionStart": entry("session-start", "startup|resume|clear|compact"),
            "PreToolUse": entry("pre-tool", "Edit|Write|MultiEdit|Bash"),
            "PostToolUse": entry("post-tool", "Edit|Write|MultiEdit"),
            "Stop": entry("stop"),
        },
    }


def claude_plugin() -> dict:
    return {
        "name": NAME,
        "version": META["version"],
        "description": META["description"],
        "author": author(),
        "repository": META["repository"],
        "license": META["license"],
        "keywords": META["keywords"],
    }


def claude_marketplace() -> dict:
    return {
        "name": NAME,
        "owner": author(),
        "metadata": {"description": META["description"], "version": META["version"]},
        "plugins": [
            {
                "name": NAME,
                "source": "./plugin",
                "description": META["description"],
                "version": META["version"],
                "category": "development",
                "keywords": META["keywords"],
            }
        ],
    }


# ───────────────────────────── Codex + Mistral Vibe ─────────────────────────────


def codex_hooks() -> dict:
    def entry(event: str) -> list[dict]:
        return [
            {
                "hooks": [
                    {
                        "type": "command",
                        "command": hook_command("codex", event),
                        "timeout": TIMEOUT[event],
                    }
                ]
            }
        ]

    return {
        "hooks": {
            "SessionStart": entry("session-start"),
            "UserPromptSubmit": entry("prompt"),
            "PreToolUse": entry("pre-tool"),
            "PostToolUse": entry("post-tool"),
            "Stop": entry("stop"),
        }
    }


def vibe_plugin() -> dict:
    """Agent Plugins 1.0 manifest at the repository root, read by Mistral Vibe."""
    return {
        "$schema": "https://agent-plugins.org/schemas/1.0.0/plugin.schema.json",
        "name": NAME,
        "version": META["version"],
        "description": META["description"],
        "author": author(),
        "repository": META["repository"],
        "license": META["license"],
        "keywords": META["keywords"],
        "extensions": {"ai.mistral.vibe": {"schemaVersion": 1, "displayName": META["displayName"]}},
    }


def codex_plugin() -> dict:
    return {
        "name": NAME,
        "version": META["version"],
        "description": META["description"],
        "author": author(),
        "repository": META["repository"],
        "license": META["license"],
        "keywords": META["keywords"],
        "hooks": "./hooks/codex-hooks.json",
        "interface": {
            "displayName": META["displayName"],
            "shortDescription": "Correct-by-construction Rust: types, spec, model checking, Kani",
            "developerName": META["author"],
            "category": "Coding",
        },
    }


def codex_marketplace() -> dict:
    return {
        "name": NAME,
        "interface": {"displayName": META["displayName"]},
        "plugins": [
            {
                "name": NAME,
                "source": {"source": "local", "path": "./plugin"},
                "policy": {"installation": "AVAILABLE", "authentication": "ON_INSTALL"},
                "category": "Coding",
            }
        ],
    }


def vibe_hooks() -> str:
    hooks = [
        ("rules", "session_start", None, "session-start", "Inject the zdack rules in zdack projects"),
        ("approve", "pre_agent", "main", "prompt", "Record the user's `zdack approve` for a pending spec or rule change"),
        ("guard", "pre_tool", "re:edit|write_file|search_replace|bash|process_start", "pre-tool", "Guard spec.rs and the rule files"),
        ("quick-check", "post_tool", "re:edit|write_file|search_replace", "post-tool", "Run clippy on the crate after a Rust edit"),
        ("verify-gate", "post_agent", "main", "stop", "Refuse to finish while scripts/verify.sh --quick is red"),
    ]
    lines = ["# Generated by scripts/build.py. Do not edit.", ""]
    for name, kind, match, event, description in hooks:
        lines += [
            "[[hooks]]",
            f'name = "{name}"',
            f'type = "{kind}"',
            *([f'match = "{match}"'] if match else []),
            f"command = {json.dumps(hook_command('vibe', event), ensure_ascii=False)}",  # a TOML basic string
            f"timeout = {float(TIMEOUT[event])}",
            # Vibe lets a call through when a non-strict pre_tool hook fails.
            *(["strict = true"] if event == "pre-tool" else []),
            f'description = "{description}"',
            "",
        ]
    return "\n".join(lines)


# ───────────────────────────── Copilot CLI ─────────────────────────────


def copilot_plugin() -> dict:
    """Copilot CLI reads .plugin/plugin.json before .claude-plugin/plugin.json; only it points at its hooks."""
    return {
        "name": NAME,
        "version": META["version"],
        "description": META["description"],
        "author": author(),
        "repository": META["repository"],
        "license": META["license"],
        "keywords": META["keywords"],
        "skills": "skills/",
        "hooks": "hooks/copilot-hooks.json",
    }


def copilot_hooks() -> dict:
    # Plugin hooks run in the plugin directory; the payload's cwd is the project.
    def entry(event: str) -> list[dict]:
        return [
            {
                "type": "command",
                "bash": hook_command("copilot", event),
                "powershell": copilot_powershell(event),
                "timeoutSec": TIMEOUT[event],
            }
        ]

    return {
        "version": 1,
        "hooks": {
            "sessionStart": entry("session-start"),
            "userPromptSubmitted": entry("prompt"),
            "preToolUse": entry("pre-tool"),
            "postToolUse": entry("post-tool"),
            "agentStop": entry("stop"),
        },
    }


# ───────────────────────────── Gemini CLI ─────────────────────────────


def gemini_extension() -> dict:
    return {"name": NAME, "version": META["version"], "description": META["description"]}


def gemini_hooks() -> dict:
    def entry(event: str, name: str, matcher: str | None = None) -> list[dict]:
        hook = {
            "name": f"zdack-{name}",
            "type": "command",
            "command": hook_command("gemini", event),
            "timeout": TIMEOUT[event] * 1000,
        }
        return [{**({"matcher": matcher} if matcher else {}), "hooks": [hook]}]

    return {
        "hooks": {
            "SessionStart": entry("session-start", "rules"),
            "BeforeAgent": entry("prompt", "approve"),
            "BeforeTool": entry("pre-tool", "guard", "write_file|replace|run_shell_command"),
            "AfterTool": entry("post-tool", "quick-check", "write_file|replace"),
            "AfterAgent": entry("stop", "verify-gate"),
        }
    }


def gemini_command(skill: str, description: str) -> str:
    prompt = (
        f"Activate the `{skill}` skill of the zdack extension and follow it exactly.\n\n"
        "User input: {{args}}"
    )
    return f"# Generated by scripts/build.py. Do not edit.\ndescription = {json.dumps(description)}\nprompt = '''\n{prompt}\n'''\n"


# ───────────────────────────── template ─────────────────────────────


def agents_md() -> str:
    rules = (ROOT / "rules.md").read_text(encoding="utf-8").strip()
    return (
        "<!-- Generated from zdack's rules.md. -->\n# Agent rules\n\n" + rules + "\n\n"
        "Without the zdack plugin, read the zdack skill before Rust work and run `scripts/verify.sh` "
        "before you say you are done.\n"
    )


def plugin_readme() -> str:
    skills = ", ".join(f"`{name}`" for name in META["commands"])
    return (
        f"# {META['displayName']} for Claude Code, Codex and Copilot CLI\n\n{META['description']}\n\n"
        "This folder is generated by `scripts/build.py` from the repository root. It bundles the skills "
        f"({skills} and the main `zdack` skill), the hooks that "
        "protect `spec.rs` and the rule files, run clippy after Rust edits and refuse to finish while "
        "`scripts/verify.sh --quick` is red, and the reference template. The hooks run the `zdack` "
        "command, which you install yourself, at the plugin's version; without it on the PATH they "
        "refuse to run and say so.\n\n"
        f"Installation, commands and limits: {META['repository']}\n"
    )


# ───────────────────────────── assembly ─────────────────────────────


def stamped(rel: str) -> str:
    """The source file with its version line set to zdack.json's version."""
    pattern, line = VERSION_LINES[rel]
    text, count = re.subn(pattern, lambda _: line, (ROOT / rel).read_text(encoding="utf-8"), flags=re.M)
    if count != 1:
        sys.exit(f"build.py: {rel} must contain exactly one line matching {pattern}, found {count}")
    return text


def files_under(directory: Path) -> list[Path]:
    out = []
    for path in sorted(directory.rglob("*")):
        rel = path.relative_to(directory)
        if any(part in SKIP or part.startswith("mutants.out") for part in rel.parts) or any(
            rel == skipped or skipped in rel.parents for skipped in SKIP_PATHS
        ):
            continue
        if path.is_file():
            out.append(path)
    return out


def outputs() -> dict[str, bytes]:
    out: dict[str, str | bytes] = {
        "plugin.json": dump(vibe_plugin()),
        ".agents/plugins/marketplace.json": dump(codex_marketplace()),
        "ai.mistral.vibe/hooks.toml": vibe_hooks(),
        "gemini-extension.json": dump(gemini_extension()),
        "hooks/hooks.json": dump(gemini_hooks()),
        ".claude-plugin/marketplace.json": dump(claude_marketplace()),
        "template/AGENTS.md": agents_md(),
        "template/CLAUDE.md": "@AGENTS.md\n",
        "template/GEMINI.md": "@AGENTS.md\n",
        "plugin/README.md": plugin_readme(),
        "plugin/.claude-plugin/plugin.json": dump(claude_plugin()),
        "plugin/hooks/hooks.json": dump(claude_hooks()),
        "plugin/.codex-plugin/plugin.json": dump(codex_plugin()),
        "plugin/hooks/codex-hooks.json": dump(codex_hooks()),
        "plugin/.plugin/plugin.json": dump(copilot_plugin()),
        "plugin/hooks/copilot-hooks.json": dump(copilot_hooks()),
    }
    for skill, description in META["commands"].items():
        out[f"commands/zdack/{skill}.toml"] = gemini_command(skill, description)
    for rel in VERSION_LINES:
        out[rel] = stamped(rel)
    readme, pins = re.subn(README_PIN[0], README_PIN[1], (ROOT / "README.md").read_text(encoding="utf-8"))
    if not pins:
        sys.exit("build.py: README.md must pin the flake as github:zdrng/zdack/v<version>")
    out["README.md"] = readme

    # The Claude Code / Codex / Copilot CLI plugin carries everything but the zdack command:
    # rules, skills and template are copied.
    copies = [ROOT / "rules.md", ROOT / "LICENSE"]
    copies += files_under(ROOT / "skills") + files_under(ROOT / "template")
    for path in copies:
        rel = path.relative_to(ROOT).as_posix()
        out[f"plugin/{rel}"] = out[rel] if rel in VERSION_LINES else path.read_bytes()
    for generated in ("template/AGENTS.md", "template/CLAUDE.md", "template/GEMINI.md"):
        out[f"plugin/{generated}"] = out[generated]
    return {k: v.encode() if isinstance(v, str) else v for k, v in out.items()}


def stale_extras(wanted: dict[str, bytes]) -> list[Path]:
    """Files inside fully generated directories that the build no longer produces."""
    extras = []
    for directory in GENERATED_DIRS:
        base = ROOT / directory
        if base.is_dir():
            for path in files_under(base):
                if path.relative_to(ROOT).as_posix() not in wanted:
                    extras.append(path)
    return extras


def main() -> int:
    check = "--check" in sys.argv[1:]
    wanted = outputs()
    differing = [rel for rel, content in wanted.items() if not (ROOT / rel).is_file() or (ROOT / rel).read_bytes() != content]
    extras = stale_extras(wanted)

    if check:
        for rel in differing:
            print(f"stale: {rel}")
        for path in extras:
            print(f"extra: {path.relative_to(ROOT)}")
        if differing or extras:
            print("Generated files are out of date. Run: python3 scripts/build.py")
            return 1
        print(f"all {len(wanted)} generated files are up to date")
        return 0

    for rel in differing:
        target = ROOT / rel
        target.parent.mkdir(parents=True, exist_ok=True)
        target.write_bytes(wanted[rel])
        source = ROOT / rel.removeprefix("plugin/")
        if rel.startswith("plugin/") and source.is_file():
            shutil.copymode(source, target)
    for path in extras:
        path.unlink()
    print(f"wrote {len(differing)} files, removed {len(extras)}, {len(wanted)} generated in total")
    return 0


if __name__ == "__main__":
    sys.exit(main())
