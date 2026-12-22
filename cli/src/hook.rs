//! `zdack hook <agent> <event>`: enforce the rules instead of only describing them.
//!
//! One engine for every supported agent, with the hook payload as JSON on stdin:
//!
//! ```text
//! agent  claude | codex | copilot | gemini | vibe | opencode
//! event  session-start  inject the compact rule set, and a hint when the project's zdack
//!                       version (zdack.toml) differs from this one
//!        prompt         record the user's `zdack approve` (agents without an "ask" decision)
//!        pre-tool       guard the specification and the rule files
//!        post-tool      run clippy on the touched crate after every Rust edit
//!        stop           refuse to finish while `scripts/verify.sh --quick` is red (max 3 times)
//! ```
//!
//! The engine reads each agent's own payload, decides once, and answers in that agent's own
//! output protocol. Active only inside repositories that contain a `zdack.toml`; everywhere else
//! every hook exits without output.
//!
//! A failure of the engine itself (a panic included) fails closed where it guards: pre-tool denies
//! the call with the reason. So does a payload that cannot be read, inside a zdack project (found
//! from the agent's working directory, as the payload cannot name it). At stop the user is told
//! that the turn ended unchecked (blocking would never end while the failure lasts). The other
//! events report it on stderr and exit 1, a non-blocking error (Copilot: 0).
//!
//! These hooks are guard rails for a cooperative agent, not a sandbox.
//!
//! Environment: `ZDACK_DATA` overrides where per-session state is kept (default: the plugin data
//! directory the agent provides, else ~/.cache/zdack). `ZDACK_LOG=<file>` records every payload.
//!
//! The guard compares names as a case-insensitive file system does (`Spec.rs` and `ſpec.rs` are
//! `spec.rs` on macOS), decides whether a path is inside the project by identity, not spelling (a
//! firmlink or bind mount of the project counts), and checks a symbolic link by its own name and
//! by its target's. A path that starts with `~` is checked both as written and in the home
//! directory: some agents expand it, others write a directory named `~`. A `zdack approve` in
//! text the engine wrote itself (the stop gate's message, fed back as a prompt) never counts.

use crate::baseline::{self, Changes};
use crate::process::run_captured;
use crate::project::{self, VERSION, regex};
use crate::py::{self, SPACE, first, get_truthy, to_str, truthy};
use regex::Regex;
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, OpenOptions};
use std::hash::{DefaultHasher, Hasher};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::LazyLock;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

pub const HARNESSES: [&str; 6] = ["claude", "codex", "copilot", "gemini", "vibe", "opencode"];
pub const EVENTS: [&str; 5] = ["session-start", "prompt", "pre-tool", "post-tool", "stop"];
/// Agents whose pre-tool hook can hand the decision to the user ("ask"). Gemini CLI has an "ask"
/// decision too, but a headless run (`gemini -p`) then waits forever, and Copilot CLI turns "ask"
/// into a bare deny whenever it cannot prompt (`copilot -p`), so both use the `zdack approve`
/// flow like the others.
const ASKS_NATIVELY: [&str; 1] = ["claude"];

const MAX_STOP_BLOCKS: i64 = 3;
const OUTPUT_LINES: usize = 60;
const APPROVAL_SECONDS: f64 = 30.0 * 60.0;
const CLIPPY_SECONDS: u64 = 280;
const VERIFY_SECONDS: u64 = 880;
const STATE_PREFIX: &str = "zdack-state-";

/// Rule files by name, in any directory of the project (the tools also read per-directory and
/// dotted configs, and a dotted one wins over the plain one), and in every directory that holds
/// the project (clippy, rustfmt, rustup and the dev shells also look there): zdack's own, the
/// Rust tools' and the dev shell's definition (the checks run inside it).
const RULE_NAMES: [&str; 17] = [
    "zdack.toml",
    "clippy.toml",
    ".clippy.toml",
    "deny.toml",
    ".deny.toml",
    "rustfmt.toml",
    ".rustfmt.toml",
    "rust-toolchain",
    "rust-toolchain.toml",
    "flake.nix",
    "flake.lock",
    "shell.nix",
    "devbox.json",
    "devbox.lock",
    "mise.toml",
    ".mise.toml",
    ".tool-versions",
];
/// The web tools' configs by stem, with any extension, in any directory: the compiler's and the
/// linter's settings (the linter takes the nearest `eslint.config.*` to each file it lints), the
/// page's Content Security Policy (Vite takes `vite.config.js` before `vite.config.ts`), and the
/// test runners'. `tsconfig*.json` too.
const RULE_STEMS: [&str; 4] = ["eslint.config.", "vite.config.", "vitest.config.", "playwright.config."];
/// Every file in a directory of these names is a rule file: the rules' teeth, and cargo's
/// configuration (`.cargo/config.toml` can turn lints off; `.cargo/mutants.toml`).
const RULE_DIRS: [&str; 2] = ["teeth", ".cargo"];
const VERIFY_SCRIPT: &str = "scripts/verify.sh";
/// The web shell's rule files, where verify.sh reads them: the dependency policy, package.json
/// (the dependencies, and the scripts verify.sh runs by name) and the bridge's build script
/// (references/shell-web.md).
const WEB_RULES: [&str; 3] = [
    "apps/web/pnpm-workspace.yaml",
    "apps/web/package.json",
    "apps/web/scripts/bridge.sh",
];
const PROTECTED: &str = r"(?i:spec\.rs|zdack\.toml|clippy\.toml|deny\.toml|rustfmt\.toml|rust-toolchain|mutants\.toml|\.cargo/config|verify\.sh|Cargo\.toml|flake\.nix|flake\.lock|shell\.nix|devbox\.json|devbox\.lock|mise\.toml|\.tool-versions|tsconfig[\w.-]*\.json|(eslint|vite|vitest|playwright)\.config\.|pnpm-workspace\.yaml|package\.json|bridge\.sh|teeth/|zdack-state-|\.zdack)";
/// Of these the shell never writes one: what a command leaves there cannot be compared.
const COMPARED: &str = r"(?i:spec\.rs|zdack\.toml|\.zdack)";

/// The whole message, and nothing else: quoting it in a longer text switches nothing.
static MODE_PHRASE: LazyLock<Regex> = LazyLock::new(|| {
    regex(&format!(
        r"(?i)\A[{SPACE}`]*zdack[{SPACE}]+(draft|promote)[{SPACE}`.!]*\z"
    ))
});
static APPROVE_PHRASE: LazyLock<Regex> = LazyLock::new(|| regex(&format!(r"(?i)\bzdack[{SPACE}]+approve\b")));
/// Shell commands that write to a file `p` names.
fn writes_to(p: &str) -> Vec<String> {
    let s = SPACE;
    vec![
        format!(r#">>?[{s}]*['"]?[^{s}'";|&]*{p}"#),
        format!(r"\b(sed|perl)\b[^;|&]*[{s}]-i[^;|&]*{p}"),
        format!(r"\b(tee|mv|cp|rm|truncate|install|ln|dd)\b[^;|&]*{p}"),
        format!(r"\bgit[{s}]+(checkout|restore|apply|stash|reset)\b[^;|&]*{p}"),
        format!(r"\b(python3?|node|ruby|bun|deno)\b[^;|&]*{p}[^;|&]*(write|open\(|>)"),
        format!(r"\*\*\* (Add|Update|Delete) File:[^\n]*{p}"),
    ]
}
fn compiled(patterns: &[String]) -> Vec<Regex> {
    patterns.iter().map(|pattern| regex(pattern)).collect()
}
/// Shell commands that WRITE to a protected file. Reading or running them is fine.
static SHELL_WRITES: LazyLock<Vec<Regex>> = LazyLock::new(|| {
    let s = SPACE;
    // A package manager's options before its subcommand, with the value of those that take one.
    let o = format!(r"([{s}]+(-C|--dir|--prefix|--cwd|--filter|-F|--workspace|-w)[{s}]+[^-{s}]\S*|[{s}]+-\S+)*");
    let mut patterns = writes_to(PROTECTED);
    patterns.extend([
        // The package managers' documented commands that rewrite package.json, as the subcommand
        // right after the manager and its options (a guard rail, not every alias or spelling).
        format!(r"\b(npm|pnpm|yarn|bun){o}[{s}]+(pkg[{s}]+(set|delete)|add|remove|rm|uninstall|update|upgrade|link|unlink)([{s};&|)]|\z)"),
        // npm's and bun's install with a package (a bare install only follows the lockfile).
        format!(r"\b(npm|bun){o}[{s}]+(install|i)([{s}]+-\S+)*[{s}]+[^-{s};&|<>]"),
    ]);
    compiled(&patterns)
});
static COMPARED_WRITES: LazyLock<Vec<Regex>> = LazyLock::new(|| compiled(&writes_to(COMPARED)));
static RUST_FILE: LazyLock<Regex> = LazyLock::new(|| regex(r"(\.rs|/Cargo\.toml|^Cargo\.toml)\n?\z"));
static PATCH_HEADER: LazyLock<Regex> = LazyLock::new(|| regex(r"^\*\*\* (Add|Update|Delete) File: (.+)\z"));
static PATCH_MOVE: LazyLock<Regex> = LazyLock::new(|| regex(r"^\*\*\* Move to: (.+)\z"));
/// The shell running the engine directly writes its state: a prompt payload piped to it would
/// approve. `hook` as zdack's subcommand, with zdack in a command's position (also after a shell's
/// `-c`). A text match: another spelling of the call (`$z hook`, a script) is not caught.
static ENGINE_RUN: LazyLock<Regex> = LazyLock::new(|| {
    let s = SPACE;
    regex(&format!(
        r#"(?i)(^|[;&|(){{}}!`]|\b(ba|z|da|k)?sh([{s}]+-\w+)*[{s}]+['"]?)[{s}]*((\w+=\S*|exec|command|env|nohup|sudo|time|xargs|if|then|do|else|while|until)[{s}]+)*['"]?(\S*/)?zdack['"]?[{s}]+(-\S+[{s}]+)*hook\b"#
    ))
});
/// Cargo.toml tables that cannot switch a check off: dependencies and badges. Not metadata: Kani
/// reads its flags from `[package.metadata.kani]` and `[workspace.metadata.kani]`.
static FREE_TABLE: LazyLock<Regex> =
    LazyLock::new(|| regex(r"^\[((workspace\.|target\..+\.)?(dev-|build-)?dependencies|badges)(\.|\])"));
static PACKAGE_TABLE: LazyLock<Regex> = LazyLock::new(|| regex(r"^\[package\]"));
/// `[package]` keys that cannot switch a check off: its description, and what it inherits from
/// the workspace (whose manifest is checked).
static PACKAGE_FREE: LazyLock<Regex> = LazyLock::new(|| {
    regex(&format!(
        r"^((name|version|description|license|authors|repository|homepage|documentation|readme|keywords|categories|publish)[{SPACE}]*=|[\w-]+\.workspace[{SPACE}]*=[{SPACE}]*true\z)"
    ))
});
static SPACES: LazyLock<Regex> = LazyLock::new(|| regex(&format!("[{SPACE}]+")));
static PACKAGE_NAME: LazyLock<Regex> =
    LazyLock::new(|| regex(&format!(r#"(?m)^[{SPACE}]*name[{SPACE}]*=[{SPACE}]*"([^"]+)""#)));

const WRITE_TOOLS: [&str; 4] = ["write", "write_file", "create_file", "create"];
const REPLACE_TOOLS: [&str; 5] = ["edit", "replace", "str_replace", "search_replace", "str_replace_editor"];
const MULTI_TOOLS: [&str; 2] = ["multiedit", "multi_edit"];
const PATCH_TOOLS: [&str; 2] = ["apply_patch", "patch"];
const SHELL_TOOLS: [&str; 8] = [
    "bash",
    "powershell",
    "run_shell_command",
    "shell",
    "exec_command",
    "process_start",
    "local_shell",
    "shell_command",
];
const OLD_KEYS: [&str; 3] = ["old_string", "oldString", "old_str"];
const NEW_KEYS: [&str; 3] = ["new_string", "newString", "new_str"];
const ALL_KEYS: [&str; 3] = ["replace_all", "replaceAll", "allow_multiple"];

/// A failure of the engine itself (see the module docs for what each event does with it).
type Failure = String;

// ───────────────────────────── input ─────────────────────────────

struct Hook<'a> {
    harness: &'a str,
    data: Map<String, Value>,
    /// Why the payload could not be read (then `data` is empty, and `cwd` the agent's working
    /// directory); pre-tool denies such a call inside a zdack project.
    unreadable: Option<String>,
    cwd: String,
    session: String,
}

fn env_nonempty(key: &str) -> Option<String> {
    std::env::var_os(key)
        .filter(|v| !v.is_empty())
        .map(|v| v.to_string_lossy().into_owned())
}

impl<'a> Hook<'a> {
    fn read(harness: &'a str, event: &str) -> Result<Self, Failure> {
        let mut input = Vec::new();
        io::stdin().read_to_end(&mut input).map_err(|e| e.to_string())?;
        // An empty payload is an empty object. Anything else that is not one (JSON that Python
        // would read but serde_json rejects: a lone surrogate, deep nesting, NaN) is unreadable.
        let (data, unreadable) = if input.iter().all(u8::is_ascii_whitespace) {
            (Map::new(), None)
        } else {
            match serde_json::from_slice(&input) {
                Ok(Value::Object(map)) => (map, None),
                Ok(_) => (Map::new(), Some("the hook payload is not a JSON object".to_string())),
                Err(e) => (Map::new(), Some(format!("the hook payload cannot be read: {e}"))),
            }
        };
        if let Some(log) = env_nonempty("ZDACK_LOG") {
            // A debugging aid: record every payload the agent sends.
            let line = json!({"harness": harness, "event": event, "data": data});
            OpenOptions::new()
                .append(true)
                .create(true)
                .open(&log)
                .and_then(|mut file| writeln!(file, "{line}"))
                .map_err(|e| format!("{log}: {e}"))?;
        }
        let cwd = match get_truthy(&data, &["cwd"]) {
            Some(cwd) => to_str(cwd),
            None => match env_nonempty("GEMINI_PROJECT_DIR") {
                Some(dir) => dir,
                None => std::env::current_dir()
                    .map_err(|e| e.to_string())?
                    .to_string_lossy()
                    .into_owned(),
            },
        };
        let session =
            get_truthy(&data, &["session_id", "sessionID", "sessionId"]).map_or_else(|| "default".into(), to_str);
        let session = session
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
                    c
                } else {
                    '_'
                }
            })
            .take(120)
            .collect();
        Ok(Self {
            harness,
            data,
            unreadable,
            cwd,
            session,
        })
    }

    fn root(&self) -> Result<Option<PathBuf>, Failure> {
        project::find_root(&self.cwd).map_err(|e| e.to_string())
    }
}

/// One file a tool call touches, with its content after the call when known.
struct FileChange {
    path: String,
    after: Option<String>, // None: unknown, treat conservatively
    deleted: bool,
}

impl FileChange {
    fn unknown(path: String) -> Self {
        Self {
            path,
            after: None,
            deleted: false,
        }
    }
}

struct Action {
    files: Vec<FileChange>,
    command: Option<String>,
}

/// `file_system.write_file` → `write_file`, `Bash` → `bash`.
fn short_tool(name: &str) -> String {
    name.rsplit('.').next().unwrap_or_default().to_lowercase()
}

/// Apply Claude-style replacements (`old_string` → `new_string`) to `text`; None if one does not apply.
fn apply_replacements(mut text: String, edits: &[Value]) -> Result<Option<String>, Failure> {
    let keys = || OLD_KEYS.iter().chain(&NEW_KEYS).chain(&ALL_KEYS);
    for edit in edits {
        let edit = match edit {
            Value::Object(edit) => edit,
            // A string or a list without the keys changes nothing; anything else (or one that
            // has them) is an error.
            Value::String(s) if !keys().any(|k| s.contains(k)) => continue,
            Value::Array(a) if !keys().any(|k| a.iter().any(|item| item.as_str() == Some(k))) => continue,
            other => return Err(format!("an edit is not an object: {other}")),
        };
        let old = first(edit, &OLD_KEYS).map(to_str).unwrap_or_default();
        let new = first(edit, &NEW_KEYS).map(to_str).unwrap_or_default();
        let every = first(edit, &ALL_KEYS).is_some_and(truthy);
        if !old.is_empty() && !text.contains(&old) {
            return Ok(None);
        }
        text = if every {
            text.replace(&old, &new)
        } else {
            text.replacen(&old, &new, 1)
        };
    }
    Ok(Some(text))
}

/// Parse the `*** Begin Patch` format (Codex, `OpenCode`) and compute each file's result.
fn apply_patch_text(patch: &str, cwd: &str) -> Vec<FileChange> {
    fn finish(current: Option<FileChange>, mode: &str, hunks: &[Vec<&str>], changes: &mut Vec<FileChange>) {
        let Some(mut current) = current else { return };
        if mode == "update" && !current.deleted {
            let mut text = Some(py::read_text(&current.path));
            for hunk in hunks {
                let Some(before) = text else { break };
                let side = |keep: char| {
                    let lines: Vec<&str> = hunk
                        .iter()
                        .filter(|line| line.starts_with(' ') || line.starts_with(keep))
                        .map(|line| line.get(1..).unwrap_or_default())
                        .collect();
                    lines.join("\n")
                };
                let (old, new) = (side('-'), side('+'));
                text = before.contains(&old).then(|| before.replacen(&old, &new, 1));
            }
            current.after = text;
        }
        changes.push(current);
    }

    let mut changes = Vec::new();
    let mut current: Option<FileChange> = None;
    let mut hunks: Vec<Vec<&str>> = Vec::new();
    let mut mode = String::new();
    for line in py::splitlines(patch) {
        if let Some(header) = PATCH_HEADER.captures(line) {
            finish(current.take(), &mode, &hunks, &mut changes);
            let kind = header.get(1).map(|m| m.as_str().to_lowercase()).unwrap_or_default();
            let raw = py::strip(header.get(2).map(|m| m.as_str()).unwrap_or_default());
            let file = py::join_path(cwd, raw);
            changes.extend(py::expand_home(raw).map(FileChange::unknown));
            current = Some(FileChange {
                path: file,
                after: (kind == "add").then(String::new),
                deleted: kind == "delete",
            });
            mode = kind;
            hunks = Vec::new();
            continue;
        }
        let Some(change) = current.as_mut() else { continue };
        if let Some(target) = PATCH_MOVE.captures(line).and_then(|m| m.get(1)) {
            changes.push(FileChange {
                path: change.path.clone(),
                after: None,
                deleted: true,
            });
            let raw = py::strip(target.as_str());
            change.path = py::join_path(cwd, raw);
            changes.extend(py::expand_home(raw).map(FileChange::unknown));
        } else if line.starts_with("*** ") {
        } else if mode == "add" && line.starts_with('+') {
            let added = line.get(1..).unwrap_or_default();
            change.after = Some(format!("{}{added}\n", change.after.take().unwrap_or_default()));
        } else if mode == "update" {
            if line.starts_with("@@") || hunks.is_empty() {
                hunks.push(Vec::new());
            }
            if let (false, Some(hunk)) = (line.starts_with("@@"), hunks.last_mut()) {
                hunk.push(line);
            }
        }
    }
    finish(current, &mode, &hunks, &mut changes);
    changes
}

/// Normalize one tool call of any agent into the files and command it touches.
fn action_of(hook: &Hook) -> Result<Option<Action>, Failure> {
    let data = &hook.data;
    let name = get_truthy(data, &["tool_name", "tool", "toolName"])
        .map(to_str)
        .unwrap_or_default();
    let ti = match get_truthy(data, &["tool_input", "args", "toolArgs"]) {
        None => Map::new(),
        Some(Value::Object(ti)) => ti.clone(),
        // Copilot CLI passes the model's arguments as a JSON string (a patch tool: the patch).
        Some(Value::String(raw)) => match serde_json::from_str(raw) {
            Ok(Value::Object(parsed)) => parsed,
            Err(e) if py::strip(raw).starts_with('{') => {
                return Err(format!("the tool's arguments cannot be read: {e}"));
            }
            _ => Map::from_iter([("command".to_string(), Value::String(raw.clone()))]),
        },
        Some(_) => return Ok(None),
    };
    let mut tool = short_tool(&name);
    // The path as written, and in the home directory when it starts with `~` (agents that expand
    // it write there).
    let locations = |raw: &Value| {
        let raw = to_str(raw);
        let written = py::join_path(&hook.cwd, &raw);
        std::iter::once(written)
            .chain(py::expand_home(&raw))
            .collect::<Vec<_>>()
    };

    if tool == "str_replace_editor" {
        // str_replace_editor (Copilot CLI) names its operation in `command`.
        let operation = ti.get("command").filter(|v| truthy(v)).map(to_str).unwrap_or_default();
        if operation == "view" {
            return Ok(None);
        }
        if operation != "create" && operation != "str_replace" {
            // insert, undo_edit: the result is unknown
            let raw = first(&ti, &["path", "file_path"]).filter(|v| truthy(v));
            return Ok(raw.map(|raw| Action {
                files: locations(raw).into_iter().map(FileChange::unknown).collect(),
                command: None,
            }));
        }
        tool = operation;
    }

    let tool = tool.as_str();
    let is_write = WRITE_TOOLS.contains(&tool);
    let is_multi = MULTI_TOOLS.contains(&tool);
    if is_write || is_multi || REPLACE_TOOLS.contains(&tool) {
        let Some(raw) = first(&ti, &["file_path", "filePath", "path", "absolute_path"]).filter(|v| truthy(v)) else {
            return Ok(None);
        };
        let edits = if is_multi {
            match ti.get("edits") {
                Some(Value::Array(edits)) => edits.clone(),
                _ => Vec::new(),
            }
        } else {
            vec![Value::Object(ti.clone())]
        };
        let mut files = Vec::new();
        for path in locations(raw) {
            let after = if is_write {
                Some(first(&ti, &["content", "file_text"]).map(to_str).unwrap_or_default())
            } else {
                apply_replacements(py::read_text(&path), &edits)?
            };
            files.push(FileChange {
                path,
                after,
                deleted: false,
            });
        }
        return Ok(Some(Action { files, command: None }));
    }

    let command = match first(&ti, &["command", "cmd", "patch", "patchText", "input"]) {
        Some(Value::Array(words)) => words.iter().map(to_str).collect::<Vec<_>>().join(" "),
        Some(command) if truthy(command) => to_str(command),
        _ => String::new(),
    };
    let is_patch = PATCH_TOOLS.contains(&tool);
    if is_patch || command.contains("*** Begin Patch") {
        let files = apply_patch_text(&command, &hook.cwd);
        return Ok(Some(Action {
            files,
            command: (!is_patch).then_some(command),
        }));
    }
    if SHELL_TOOLS.contains(&tool) {
        return Ok(Some(Action {
            files: Vec::new(),
            command: Some(command),
        }));
    }
    Ok(None)
}

// ───────────────────────────── project ─────────────────────────────

fn resolved(file_path: &str) -> Result<PathBuf, Failure> {
    py::realpath(file_path).map_err(|e| format!("{file_path} cannot be resolved: {e}"))
}

/// Every character whose Unicode full case folding is ASCII, with that fold. A case-insensitive
/// file system (APFS) compares names folded, so `ſpec.rs` and `ruﬆfmt.toml` open `spec.rs` and
/// `rustfmt.toml`; the protected names are ASCII, so no other character can make one of them.
const ASCII_FOLDS: [(char, &str); 11] = [
    ('\u{df}', "ss"),
    ('\u{17f}', "s"),
    ('\u{1e9e}', "ss"),
    ('\u{212a}', "k"),
    ('\u{fb00}', "ff"),
    ('\u{fb01}', "fi"),
    ('\u{fb02}', "fl"),
    ('\u{fb03}', "ffi"),
    ('\u{fb04}', "ffl"),
    ('\u{fb05}', "st"),
    ('\u{fb06}', "st"),
];

/// `text` with every character of [`ASCII_FOLDS`] replaced by its fold.
fn ascii_folded(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match ASCII_FOLDS.iter().find(|(from, _)| *from == c) {
            Some((_, to)) => out.push_str(to),
            None => out.push(c),
        }
    }
    out
}

/// A name as a case-insensitive file system compares it with an ASCII name.
fn folded(name: &str) -> String {
    ascii_folded(name).to_lowercase()
}

/// A directory's identity: two paths that name the same directory (a firmlink, a bind mount,
/// another spelling on a case-insensitive file system) have the same one.
#[cfg(unix)]
fn identity(path: &Path) -> io::Result<(u64, u64)> {
    use std::os::unix::fs::MetadataExt;
    fs::metadata(path).map(|meta| (meta.dev(), meta.ino()))
}

#[cfg(not(unix))]
fn identity(path: &Path) -> io::Result<PathBuf> {
    fs::canonicalize(path)
}

/// The path of `target` (resolved) inside `root`, `/`-separated; None if outside. Decided by
/// identity, not by spelling: the nearest existing ancestor of `target` that is `root` itself.
fn relative(root: &Path, target: &Path) -> Result<Option<String>, Failure> {
    let root_id = identity(root).map_err(|e| format!("{}: {e}", root.display()))?;
    for ancestor in target.ancestors() {
        if identity(ancestor).is_ok_and(|id| id == root_id) {
            let rest: Vec<String> = target
                .strip_prefix(ancestor)
                .unwrap_or(target)
                .iter()
                .map(|part| part.to_string_lossy().into_owned())
                .collect();
            return Ok(Some(if rest.is_empty() { ".".into() } else { rest.join("/") }));
        }
    }
    Ok(None)
}

/// Everything in a Cargo.toml that can switch a check off: all but the dependencies and the
/// package's description (which crates and targets exist and whether their tests run, lints,
/// profiles, features, build scripts). A multi-line string could hide a table header, so a
/// manifest with one counts whole.
fn checked_section(text: &str) -> String {
    let whole = text.contains("\"\"\"") || text.contains("'''");
    let (mut free, mut package) = (false, false);
    let mut keep = Vec::new();
    for line in py::splitlines(text) {
        let stripped = py::strip(line);
        if stripped.is_empty() || stripped.starts_with('#') {
            continue;
        }
        if !whole {
            if stripped.starts_with('[') {
                free = FREE_TABLE.is_match(stripped);
                package = PACKAGE_TABLE.is_match(stripped);
            } else if package && PACKAGE_FREE.is_match(stripped) {
                continue;
            }
            if free {
                continue;
            }
        }
        keep.push(SPACES.replace_all(stripped, " ").into_owned());
    }
    keep.join("\n")
}

/// All a new Cargo.toml may check without approval: a package with the workspace's lints (a
/// manifest without `[lints]` gets none of them).
const NEW_CRATE: &str = "[package]\n[lints]\nworkspace = true";

fn tail(text: &str) -> String {
    let lines = py::splitlines(py::strip(text));
    lines
        .get(lines.len().saturating_sub(OUTPUT_LINES)..)
        .unwrap_or_default()
        .join("\n")
}

// ───────────────────────────── state ─────────────────────────────

fn data_dir() -> Result<PathBuf, Failure> {
    let base = ["ZDACK_DATA", "CLAUDE_PLUGIN_DATA", "COPILOT_PLUGIN_DATA", "PLUGIN_DATA"]
        .iter()
        .find_map(|key| env_nonempty(key))
        .map(PathBuf::from)
        .or_else(|| py::home().map(|home| PathBuf::from(py::normpath(&home)).join(".cache").join("zdack")))
        .ok_or("no home directory for the state (set ZDACK_DATA)")?;
    fs::create_dir_all(&base).map_err(|e| format!("the state directory {}: {e}", base.display()))?;
    Ok(base)
}

fn now() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0.0, |d| d.as_secs_f64())
}

/// Per-session state: stop attempts, last green fingerprint, pending and granted approvals.
struct State {
    file: PathBuf,
    data: Map<String, Value>,
}

impl State {
    fn load(session: &str) -> Result<Self, Failure> {
        let file = data_dir()?.join(format!("{STATE_PREFIX}{session}.json"));
        let data = match py::read_text_strict(&file).map(|text| serde_json::from_str(&text)) {
            Ok(Ok(Value::Object(data))) => data,
            Ok(Ok(other)) => {
                return Err(format!("the state {} is not an object: {other}", file.display()));
            }
            Ok(Err(_)) | Err(_) => Map::new(),
        };
        Ok(Self { file, data })
    }

    fn save(&self) -> Result<(), Failure> {
        fs::write(&self.file, Value::Object(self.data.clone()).to_string())
            .map_err(|e| format!("{}: {e}", self.file.display()))
    }

    fn approved(&self) -> bool {
        self.data.get("approved_until").and_then(Value::as_f64).unwrap_or(0.0) > now()
    }

    /// Remove `key`, keeping the order of the others (as Python's `dict.pop`).
    fn take(&mut self, key: &str) -> Option<Value> {
        self.data.shift_remove(key)
    }

    fn set(&mut self, key: &str, value: Value) {
        self.data.insert(key.into(), value);
    }
}

// ───────────────────────────── output ─────────────────────────────

/// What the hook answers: a JSON line on stdout, a message on stderr, and the exit code.
#[derive(Default)]
pub struct Reply {
    stdout: Option<String>,
    stderr: Option<String>,
    code: u8,
}

impl Reply {
    fn json(answer: &Value) -> Self {
        Self {
            stdout: Some(answer.to_string()),
            ..Self::default()
        }
    }
}

fn hook_specific(event_name: &str, entries: Value) -> Value {
    let mut output = Map::from_iter([("hookEventName".to_string(), Value::from(event_name))]);
    if let Value::Object(entries) = entries {
        output.extend(entries);
    }
    json!({"hookSpecificOutput": output})
}

fn out_context(hook: &Hook, text: &str, event_name: &str) -> Reply {
    Reply::json(&match hook.harness {
        "vibe" => json!({"hook_specific_output": {"additional_context": text}}),
        "opencode" => json!({"context": text}),
        "copilot" => json!({"additionalContext": text}),
        _ => hook_specific(event_name, json!({"additionalContext": text})),
    })
}

fn out_deny(harness: &str, reason: &str) -> Reply {
    let decision = json!({"permissionDecision": "deny", "permissionDecisionReason": reason});
    Reply::json(&match harness {
        "claude" | "codex" => hook_specific("PreToolUse", decision),
        "copilot" => decision,
        _ => json!({"decision": "deny", "reason": reason}),
    })
}

fn out_ask(reason: &str) -> Reply {
    Reply::json(&hook_specific(
        "PreToolUse",
        json!({"permissionDecision": "ask", "permissionDecisionReason": reason}),
    ))
}

fn out_feedback(hook: &Hook, text: &str) -> Reply {
    Reply::json(&match hook.harness {
        "claude" | "codex" => json!({"decision": "block", "reason": text}),
        "gemini" => hook_specific("AfterTool", json!({"additionalContext": text})),
        "copilot" => json!({"additionalContext": text}),
        "vibe" => json!({"hook_specific_output": {"additional_context": text}}),
        _ => json!({"feedback": text}),
    })
}

fn out_continue(hook: &Hook, text: &str) -> Reply {
    Reply::json(&match hook.harness {
        "claude" | "codex" | "copilot" => json!({"decision": "block", "reason": text}),
        "gemini" | "vibe" => json!({"decision": "deny", "reason": text}),
        _ => json!({"continue": text}),
    })
}

fn out_message(harness: &str, text: &str) -> Reply {
    match harness {
        "vibe" => Reply::json(&json!({"system_message": text})),
        "opencode" => Reply::json(&json!({"message": text})),
        // No message field: exit code 2 shows stderr to the user as a warning.
        "copilot" => Reply {
            stdout: None,
            stderr: Some(text.into()),
            code: 2,
        },
        _ => Reply::json(&json!({"systemMessage": text})),
    }
}

// ───────────────────────────── guard ─────────────────────────────

/// A rule file by name (folded): [`RULE_NAMES`], [`RULE_STEMS`] and `tsconfig*.json`.
fn rule_name(name: &str) -> bool {
    RULE_NAMES.contains(&name)
        || RULE_STEMS.iter().any(|stem| name.starts_with(stem))
        || (name.starts_with("tsconfig") && Path::new(name).extension().is_some_and(|ext| ext == "json"))
}

/// Whether two paths name the same existing directory.
fn same_dir(a: &Path, b: &Path) -> bool {
    matches!((identity(a), identity(b)), (Ok(a), Ok(b)) if a == b)
}

/// A file outside the project that its checks still read: cargo's configuration in any `.cargo`
/// directory and in `$CARGO_HOME` (cargo reads every parent directory's and `~/.cargo`'s), and a
/// [`RULE_NAMES`] file in a directory that holds the project (the tools that look upwards).
/// `written` and `target` are the path as written and resolved; `names` their folded names.
fn rule_outside(root: &Path, written: &Path, target: &Path, names: &[String; 2]) -> bool {
    let parents = [written.parent(), target.parent()];
    let cargo_home = env_nonempty("CARGO_HOME").map(PathBuf::from);
    let in_cargo_dir = parents.iter().flatten().any(|parent| {
        parent
            .file_name()
            .is_some_and(|n| folded(&n.to_string_lossy()) == ".cargo")
            || cargo_home.as_deref().is_some_and(|home| same_dir(parent, home))
    });
    if in_cargo_dir && names.iter().any(|n| n == "config" || n == "config.toml") {
        return true;
    }
    let holds_project = |dir: &Path| root.ancestors().skip(1).any(|ancestor| same_dir(ancestor, dir));
    names.iter().any(|n| RULE_NAMES.contains(&n.as_str()))
        && parents.iter().flatten().any(|parent| holds_project(parent))
}

/// What a call would change.
#[derive(Default)]
struct Violations {
    /// Rule files, and a spec nothing is approved of yet: the user approves the edit.
    targets: Vec<String>,
    /// Approved spec items: `spec.rs` → item → its new source. The user approves the items.
    spec: BTreeMap<String, Changes>,
    /// The same, in words.
    changes: Vec<String>,
    /// Refused outright, with the reason: no approval lets it through.
    refused: Option<String>,
}

impl Violations {
    fn refuse(reason: String) -> Self {
        Self {
            refused: Some(reason),
            ..Self::default()
        }
    }
}

fn managed(what: &str) -> Violations {
    Violations::refuse(format!(
        "zdack: {what} is managed by the zdack hooks and must not be changed by the agent."
    ))
}

/// Judges a call that leaves `change.after` in the `spec.rs` at `rel`.
fn judge_spec(root: &Path, rel: &str, change: &FileChange, draft: bool, into: &mut Violations) {
    if !baseline::exists(root) {
        if !draft {
            into.targets.push(format!("the SPECIFICATION ({rel})"));
        }
        return;
    }
    if change.after.is_none() && !change.deleted {
        into.refused = Some(format!(
            "zdack: NOT applied. What this call leaves in {rel} is not known, so it cannot be compared with \
             what the user approved. Read the file again, then change it with the edit or write tool."
        ));
        return;
    }
    let after = if change.deleted { None } else { change.after.as_deref() };
    let report = match baseline::judge(root, rel, after, draft) {
        Ok(report) => report,
        Err(e) => {
            into.refused = Some(format!(
                "zdack: NOT applied. The spec must stay readable, so that it can be compared with what the \
                 user approved: {e}. Make the edit so that the whole file parses."
            ));
            return;
        }
    };
    // What is already so on disk is not this call's doing: after an approval of several items
    // the agent applies them one by one.
    let path = root.join(rel);
    let before = path
        .is_file()
        .then(|| baseline::judge(root, rel, Some(&py::read_text(&path.to_string_lossy())), draft))
        .and_then(Result::ok)
        .unwrap_or_default();
    for finding in report.findings {
        if before.findings.contains(&finding) {
            continue;
        }
        into.changes.push(format!("{finding} [{rel}]"));
        into.spec
            .entry(rel.into())
            .or_default()
            .insert(finding.key, finding.source);
    }
}

/// Judges the function contracts in what a call leaves in the Rust file at `rel`: they are spec
/// that stands beside the code, so only they are compared, never the code.
fn judge_contracts(root: &Path, rel: &str, change: &FileChange, draft: bool, into: &mut Violations) {
    let path = root.join(rel);
    let before = path.is_file().then(|| py::read_text(&path.to_string_lossy()));
    let after = if change.deleted { None } else { change.after.as_deref() };
    if !baseline::exists(root) {
        // An unknown result counts as a file without its contracts.
        if !draft && baseline::contracts_differ(rel, &before.unwrap_or_default(), after) {
            into.targets.push(format!("a CONTRACT ({rel})"));
        }
        return;
    }
    let found = match baseline::judge_contracts(root, rel, after, draft) {
        Ok(found) => found,
        Err(e) => {
            into.refused = Some(format!(
                "zdack: NOT applied. This file holds function contracts, which must stay comparable with what the \
                 user approved: {e}. Make the edit so that the whole file parses."
            ));
            return;
        }
    };
    if found.is_empty() {
        return;
    }
    if change.after.is_none() && !change.deleted {
        into.refused = Some(format!(
            "zdack: NOT applied. What this call leaves in {rel} is not known, and the file holds function \
             contracts the user approved. Read the file again, then change it with the edit or write tool."
        ));
        return;
    }
    let known = baseline::judge_contracts(root, rel, before.as_deref(), draft).unwrap_or_default();
    for finding in found.into_iter().filter(|f| !known.contains(f)) {
        into.changes.push(format!("{finding}: a CONTRACT ({rel})"));
        into.spec
            .entry(rel.into())
            .or_default()
            .insert(finding.key, finding.source);
    }
}

/// A shell command that writes a file of one of these names.
fn writes_one_of(command: &str, names: &[String]) -> bool {
    if names.is_empty() {
        return false;
    }
    let names: Vec<String> = names.iter().map(|name| regex::escape(name)).collect();
    let pattern = format!(r"(?i:\b(?:{})\b)", names.join("|"));
    compiled(&writes_to(&pattern)).iter().any(|p| p.is_match(command))
}

/// What this call would change that needs approval, and whether it is refused outright.
///
/// A file counts by its name as written and by the name of what it resolves to (a symbolic link
/// to spec.rs is the spec), compared as a case-insensitive file system compares them.
fn violations(root: &Path, action: &Action) -> Result<Violations, Failure> {
    let mut found = Violations::default();
    let draft = baseline::is_draft(root);
    for change in &action.files {
        let target = resolved(&change.path)?;
        let written = py::path_name(&change.path);
        let both = [
            folded(written),
            folded(&target.file_name().unwrap_or_default().to_string_lossy()),
        ];
        let named = |name: &str| both.iter().any(|n| n == name);
        if both.iter().any(|n| n.starts_with(STATE_PREFIX)) {
            return Ok(managed(&format!("zdack's own state ({written})")));
        }
        let Some(rel) = relative(root, &target)? else {
            if rule_outside(root, Path::new(&change.path), &target, &both) {
                found
                    .targets
                    .push(format!("a RULE file outside the project ({})", target.display()));
            }
            continue;
        };
        let lower = folded(&rel);
        let parent_parts = lower.rsplit_once('/').map_or("", |(parent, _)| parent);
        if lower == baseline::DIR || lower.starts_with(".zdack/") {
            return Ok(managed(&format!("the approved spec ({rel})")));
        }
        if named("spec.rs") {
            judge_spec(root, &rel, change, draft.clone()?, &mut found);
        } else if lower == "zdack.toml" && !keeps_mode(root, change) {
            return Ok(Violations::refuse(
                "zdack: NOT applied. Only the user switches the mode (`mode` in zdack.toml), with the message \
                 `zdack draft` or `zdack promote`; no approval covers it. Any other change to zdack.toml: use the \
                 edit tool and leave `mode` as it is."
                    .into(),
            ));
        } else if lower == VERIFY_SCRIPT
            || WEB_RULES.contains(&lower.as_str())
            || both.iter().any(|name| rule_name(name))
            || parent_parts.split('/').any(|part| RULE_DIRS.contains(&part))
        {
            found.targets.push(format!("a RULE file ({rel})"));
        } else if named("cargo.toml") {
            let is_new = !Path::new(&change.path).exists();
            let before = checked_section(&py::read_text(&change.path));
            let after = change
                .after
                .as_deref()
                .map(|after| checked_section(if change.deleted { "" } else { after }));
            if is_new && after.as_deref() == Some(NEW_CRATE) {
                continue; // a new crate that inherits the workspace lints
            }
            if is_new || after.as_ref() != Some(&before) {
                found
                    .targets
                    .push(format!("a RULE file ({rel}: what it builds, tests or lints)"));
            }
        } else if Path::new(&lower).extension().is_some_and(|ext| ext == "rs") {
            judge_contracts(root, &rel, change, draft.clone()?, &mut found);
        }
    }
    if let Some(command) = action.command.as_deref().filter(|c| !c.is_empty()) {
        // `(?i)` folds `ſ` and the Kelvin sign, but not `ß` or the ligatures.
        let command = ascii_folded(command);
        if ENGINE_RUN.is_match(&command) {
            return Ok(managed("zdack's own state (through `zdack hook`)"));
        }
        if writes_one_of(&command, &baseline::contract_files(root)) {
            return Ok(Violations::refuse(
                "zdack: NOT run. This command writes a file that holds function contracts the user approved, and \
                 what the shell leaves there cannot be compared with them. Use the edit or write tool."
                    .into(),
            ));
        }
        if SHELL_WRITES.iter().any(|pattern| pattern.is_match(&command)) {
            if command.to_lowercase().contains(STATE_PREFIX) {
                return Ok(managed("zdack's own state"));
            }
            if COMPARED_WRITES.iter().any(|pattern| pattern.is_match(&command)) && baseline::exists(root) {
                return Ok(Violations::refuse(
                    "zdack: NOT run. The shell never writes spec.rs, zdack.toml or .zdack/: what it leaves there \
                     cannot be compared with what the user approved. Use the edit or write tool."
                        .into(),
                ));
            }
            // Nothing is approved in a new draft: its spec is the agent's to write.
            let others = regex(r"(?i)spec\.rs").replace_all(&command, "");
            if draft.clone()? && !SHELL_WRITES.iter().any(|pattern| pattern.is_match(&others)) {
                return Ok(found);
            }
            found
                .targets
                .push("a protected file (spec.rs, a rule file or Cargo.toml) through the shell".into());
        }
    }
    Ok(found)
}

/// Whether a call leaves `mode` in zdack.toml as it is.
fn keeps_mode(root: &Path, change: &FileChange) -> bool {
    let before = py::read_text(&root.join("zdack.toml").to_string_lossy());
    !change.deleted
        && change
            .after
            .as_deref()
            .is_some_and(|after| baseline::mode_entry(after) == baseline::mode_entry(&before))
}

/// What the agent is told when a call would change approved spec items.
fn spec_reason(changes: &[String]) -> String {
    format!(
        "zdack: NOT applied. The user approved this part of the spec as it is, and this would change it:\n  {}\n\
         zdack remembers exactly these items. Collect every such change first (try each edit once), then \
         ask once. Show the user behaviour, never a diff of spec.rs: for each change a concrete situation, \
         what happens today, what would happen, the shortest trace if there is one, and your suggestion. If they \
         agree they reply `zdack approve`; end your turn and wait. Then apply exactly these items. A new \
         property needs no question: a new function and its entry in the judge_* list, with everything it \
         needs named by its full path or imported inside the function.",
        changes.join("\n  ")
    )
}

fn ask_reason(targets: &[String]) -> String {
    let what = targets.join("; ");
    if targets
        .iter()
        .any(|t| t.starts_with("the SPECIFICATION") || t.starts_with("a CONTRACT"))
    {
        return format!(
            "zdack: this changes {what}. Every spec change needs the user's explicit approval. \
             Before approving: the assistant must state in plain words which property is added, \
             changed or removed, and why."
        );
    }
    format!(
        "zdack: this changes {what}. Rules are never relaxed to make checks pass. Approve only if you asked for it."
    )
}

fn approval_reason(targets: &[String]) -> String {
    format!(
        "zdack: NOT applied. This would change {}, which needs the user's explicit approval. \
         Do this now: tell the user in plain words what you want to change and why (for the spec: which \
         property is added, changed or removed). Ask them to reply with `zdack approve` if they agree, then \
         end your turn and wait. Do not try another way to make this change. After the approval, apply \
         exactly the change you described.",
        targets.join("; ")
    )
}

// ───────────────────────────── events ─────────────────────────────

fn session_start(hook: &Hook) -> Result<Reply, Failure> {
    let Some(root) = hook.root()? else {
        return Ok(Reply::default());
    };
    let mut text = project::rules_text();
    if let Some(hint) = project::version_hint(hook.harness, &root) {
        text = format!("{text}\n\n{hint}");
    }
    match baseline::is_draft(&root) {
        Ok(true) => text = format!("{text}\n\n{DRAFT_RULES}"),
        Ok(false) => {}
        Err(e) => text = format!("{text}\n\nzdack: {e}: tell the user."),
    }
    Ok(out_context(hook, &text, "SessionStart"))
}

/// Something only the user's own message does; the user sees what, where the agent can show it.
fn out_done(hook: &Hook, shown: &str, told: &str) -> Reply {
    let event = if hook.harness == "gemini" {
        "BeforeAgent"
    } else {
        "UserPromptSubmit"
    };
    match hook.harness {
        "claude" | "codex" | "gemini" => {
            let mut answer = hook_specific(event, json!({"additionalContext": told}));
            if let Value::Object(answer) = &mut answer {
                answer.insert("systemMessage".into(), shown.into());
            }
            Reply::json(&answer)
        }
        _ => out_context(hook, &format!("{told}\nTell the user: {shown}"), event),
    }
}

fn switch_mode(hook: &Hook, root: &Path, to: &str) -> Reply {
    let failed = |e: String| {
        out_done(
            hook,
            &format!("zdack: `zdack {to}` changed nothing: {e}."),
            &format!("zdack: the user sent `zdack {to}`, but it failed and changed nothing: {e}."),
        )
    };
    if to == "draft" {
        return match baseline::start_draft(root) {
            Err(e) => failed(e),
            Ok(()) => out_done(
                hook,
                "zdack: this project is a draft now. What you approved before stays protected.",
                &format!("zdack: the user made this project a draft. {DRAFT_RULES}"),
            ),
        };
    }
    match baseline::promote(root) {
        Err(e) => failed(e),
        Ok(specs) => out_done(
            hook,
            &format!(
                "zdack: approved as it is now: {}. The project is in normal mode.",
                specs.join(", ")
            ),
            "zdack: the user approved the whole specification as it is now, and the project is in normal \
             mode. Run scripts/verify.sh --full and report the result. Reports no longer say \
             UNREVIEWED SPECIFICATION.",
        ),
    }
}

/// What holds in a draft, for the agent.
const DRAFT_RULES: &str = "DRAFT: new spec content needs no approval; record every assumption you make in \
    assumptions.md (the situation, what you chose, its identifier in the spec). What the user approved \
    stays protected, as do the rule files. Every report starts with UNREVIEWED SPECIFICATION. \
    A draft is never released: scripts/verify.sh --full and CI fail until the user reviews it (the promote skill).";

fn prompt(hook: &Hook) -> Result<Reply, Failure> {
    let Some(root) = hook.root()? else {
        return Ok(Reply::default());
    };
    let text = get_truthy(&hook.data, &["prompt", "text"])
        .map(to_str)
        .unwrap_or_default();
    if let Some(to) = MODE_PHRASE.captures(&text).and_then(|c| c.get(1)) {
        return Ok(switch_mode(hook, &root, &to.as_str().to_lowercase()));
    }
    if !APPROVE_PHRASE.is_match(&text) {
        return Ok(Reply::default());
    }
    let mut state = State::load(&hook.session)?;
    // Text zdack wrote never approves: the stop gate's message quotes verify.sh's output, which
    // the agent controls, and some agents feed it back as a prompt (OpenCode, maybe others).
    let continued = state.data.get("continued").and_then(Value::as_str).map(py::strip);
    if py::strip(&text).starts_with("zdack:") || continued.is_some_and(|c| !c.is_empty() && text.contains(c)) {
        return Ok(Reply::default());
    }
    let spec = state.take("pending_spec");
    let rules = state.take("pending_rules").is_some();
    state.take("pending");
    // The items the user was asked about, and nothing else, become what is approved. They are
    // remembered per project: a session can visit more than one.
    let mut approved = Vec::new();
    if let Some(Value::Object(projects)) = &spec
        && let Some(items) = projects.get(&*root.to_string_lossy())
    {
        let items: BTreeMap<String, Changes> =
            serde_json::from_value(items.clone()).map_err(|e| format!("the pending spec change: {e}"))?;
        for (rel, changes) in &items {
            baseline::approve(&root, rel, changes)?;
            approved.extend(changes.keys().map(|key| {
                if key.is_empty() {
                    format!("the whole file {rel}")
                } else {
                    format!("{key} [{rel}]")
                }
            }));
        }
    }
    if rules || approved.is_empty() {
        let until = serde_json::Number::from_f64(now() + APPROVAL_SECONDS).map_or(Value::Null, Value::Number);
        state.set("approved_until", until);
    }
    state.save()?;
    if approved.is_empty() {
        return Ok(out_context(
            hook,
            "zdack: the user approved the spec or rule change you proposed. Apply exactly the change \
             you described, nothing more. The approval ends with this turn.",
            if hook.harness == "gemini" {
                "BeforeAgent"
            } else {
                "UserPromptSubmit"
            },
        ));
    }
    let list = approved.join(", ");
    Ok(out_done(
        hook,
        &format!("zdack: approved: {list}."),
        &format!(
            "zdack: the user approved these spec items exactly as you proposed them: {list}. Apply them now, \
             unchanged; any other version of them asks again.{}",
            if rules {
                " The rule change you proposed is approved too, for this turn."
            } else {
                ""
            }
        ),
    ))
}

fn pre_tool(hook: &Hook) -> Result<Reply, Failure> {
    let Some(root) = hook.root()? else {
        return Ok(Reply::default());
    };
    if let Some(why) = &hook.unreadable {
        return Err(why.clone()); // the call cannot be checked: deny, as every failure
    }
    let Some(action) = action_of(hook)? else {
        return Ok(Reply::default());
    };
    let found = violations(&root, &action)?;
    if let Some(reason) = &found.refused {
        return Ok(out_deny(hook.harness, reason));
    }
    if found.changes.is_empty() {
        if found.targets.is_empty() {
            return Ok(Reply::default());
        }
        if ASKS_NATIVELY.contains(&hook.harness) {
            return Ok(out_ask(&ask_reason(&found.targets)));
        }
    }
    let mut state = State::load(&hook.session)?;
    if found.changes.is_empty() && state.approved() {
        return Ok(Reply::default());
    }
    state.set("pending", Value::Bool(true));
    if !found.targets.is_empty() {
        state.set("pending_rules", Value::Bool(true));
    }
    if found.changes.is_empty() {
        state.save()?;
        return Ok(out_deny(hook.harness, &approval_reason(&found.targets)));
    }
    let mut projects = match state.take("pending_spec") {
        Some(Value::Object(projects)) => projects,
        _ => Map::new(),
    };
    let key = root.to_string_lossy().into_owned();
    let mut items: BTreeMap<String, Changes> = projects
        .get(&key)
        .and_then(|items| serde_json::from_value(items.clone()).ok())
        .unwrap_or_default();
    for (rel, changes) in found.spec {
        items.entry(rel).or_default().extend(changes);
    }
    projects.insert(key, serde_json::to_value(items).map_err(|e| e.to_string())?);
    state.set("pending_spec", Value::Object(projects));
    state.save()?;
    let mut reason = spec_reason(&found.changes);
    if !found.targets.is_empty() {
        reason = format!("{reason}\n{}", approval_reason(&found.targets));
    }
    Ok(out_deny(hook.harness, &reason))
}

/// The package of the nearest Cargo.toml above `file`, up to the project root.
fn package_of(root: &Path, file: &Path) -> Result<Option<String>, Failure> {
    for directory in file.ancestors().skip(1) {
        let manifest = directory.join("Cargo.toml");
        if manifest.is_file() {
            let text = py::read_text_strict(&manifest).map_err(|e| format!("{}: {e}", manifest.display()))?;
            let name = PACKAGE_NAME
                .captures(&text)
                .and_then(|c| c.get(1))
                .map(|m| m.as_str().to_string());
            return Ok(name.filter(|_| text.contains("[package]")));
        }
        if directory == root {
            break;
        }
    }
    Ok(None)
}

fn post_tool(hook: &Hook) -> Result<Reply, Failure> {
    let Some(root) = hook.root()? else {
        return Ok(Reply::default());
    };
    let Some(action) = action_of(hook)? else {
        return Ok(Reply::default());
    };
    let mut touched = Vec::new();
    for change in action.files.iter().filter(|c| !c.deleted) {
        let real = resolved(&change.path)?;
        if RUST_FILE.is_match(&change.path) && relative(&root, &real)?.is_some() {
            touched.push(real);
        }
    }
    if touched.is_empty() {
        return Ok(Reply::default());
    }
    let mut packages = BTreeSet::new();
    for file in &touched {
        packages.insert(package_of(&root, file)?);
    }
    let target: Vec<String> = match packages.first() {
        Some(Some(package)) if packages.len() == 1 => vec!["-p".into(), package.clone()],
        _ => vec!["--workspace".into()],
    };
    let shell = match project::dev_shell(&root) {
        Ok(shell) => shell,
        Err(e) => {
            return Ok(out_feedback(
                hook,
                &format!("zdack: the quick check could not run: {e}. Ask the user to fix it (zdack.toml is theirs)."),
            ));
        }
    };
    let cmd: Vec<String> = shell
        .into_iter()
        .chain(["cargo", "clippy"].map(String::from))
        .chain(target.iter().cloned())
        .chain(
            [
                "--all-targets",
                "--quiet",
                "--message-format=short",
                "--",
                "-D",
                "warnings",
            ]
            .map(String::from),
        )
        .collect();
    match run_captured(&cmd, &root, Duration::from_secs(CLIPPY_SECONDS)) {
        Err(e) => Ok(Reply {
            stderr: Some(format!("zdack: quick check skipped ({e})")),
            ..Reply::default()
        }),
        Ok(result) if !result.status.success() => Ok(out_feedback(
            hook,
            &format!(
                "zdack: the edit was applied, but the quick check (clippy {}) failed:\n{}\n\n\
                 Fix the cause in the code or the types. Do not silence lints.",
                target.join(" "),
                tail(&result.stderr)
            ),
        )),
        Ok(_) => Ok(Reply::default()),
    }
}

/// Never the project's sources, in any directory: version control, dependencies, cargo-mutants'
/// output, and editor state.
const SKIP_DIRS: [&str; 7] = [
    ".git",
    "node_modules",
    ".gradle",
    "mutants.out",
    "mutants.out.old",
    ".idea",
    ".vscode",
];
const SKIP_FILES: [&str; 1] = [".DS_Store"];
/// What the tools write, skipped only where they write it: at the root and next to a manifest. A
/// source directory of the same name (a `dist` module) still counts.
const OUTPUT_DIRS: [&str; 5] = ["target", "build", "dist", "test-results", "playwright-report"];
const MANIFESTS: [&str; 6] = [
    "Cargo.toml",
    "package.json",
    "build.gradle",
    "build.gradle.kts",
    "settings.gradle",
    "settings.gradle.kts",
];

/// The name and content of every file the checks may read, as one hash: every file outside
/// [`SKIP_DIRS`], [`SKIP_FILES`] and build output, not only source files (the checks read configs
/// without a suffix, test data and snapshots), and whatever git ignores (the agent writes the
/// ignore rules). Content, not modification time: verify.sh regenerates the web shell's bridge
/// (the same files) on every run. Only a cache key for "nothing changed since the last green
/// run", so no cryptographic hash is needed (a new Rust version may hash differently: that costs
/// one extra verify run).
fn fingerprint(root: &Path) -> String {
    let mut hasher = DefaultHasher::new();
    fingerprint_dir(root, root, &mut hasher);
    format!("{:016x}", hasher.finish())
}

/// One directory of `os.walk(root)`: its files in name order, then its subdirectories in name
/// order (a symbolic link to a directory counts by its target's name, and is not followed).
fn fingerprint_dir(root: &Path, dir: &Path, hasher: &mut DefaultHasher) {
    let Ok(entries) = fs::read_dir(dir) else { return };
    let (mut dirs, mut files) = (Vec::new(), Vec::new());
    for entry in entries.flatten() {
        if fs::metadata(entry.path()).is_ok_and(|m| m.is_dir()) {
            dirs.push(entry.file_name());
        } else if !SKIP_FILES.iter().any(|skip| entry.file_name() == *skip) {
            files.push(entry.file_name());
        }
    }
    files.sort();
    let writes_output = dir == root || MANIFESTS.iter().any(|manifest| dir.join(manifest).is_file());
    dirs.retain(|d| {
        !SKIP_DIRS
            .iter()
            .chain(if writes_output { &OUTPUT_DIRS[..] } else { &[] })
            .any(|skip| d == skip)
    });
    dirs.sort();
    for name in files {
        hash_file(root, &dir.join(&name), hasher);
    }
    for name in dirs {
        let path = dir.join(&name);
        match fs::read_link(&path) {
            Ok(target) => {
                hasher.write(path.strip_prefix(root).unwrap_or(&path).as_os_str().as_encoded_bytes());
                hasher.write(target.as_os_str().as_encoded_bytes());
            }
            Err(_) => fingerprint_dir(root, &path, hasher),
        }
    }
}

/// One file's name and content.
fn hash_file(root: &Path, path: &Path, hasher: &mut DefaultHasher) {
    hasher.write(path.strip_prefix(root).unwrap_or(path).as_os_str().as_encoded_bytes());
    // A file that cannot be read (a dangling link) still counts, so the gate keeps running. Only
    // regular files are read: opening a named pipe would wait for a writer.
    let read = fs::metadata(path).and_then(|meta| {
        if meta.is_file() {
            hash_content(path, hasher)
        } else {
            Err(io::Error::other("not a regular file"))
        }
    });
    if let Err(e) = read {
        hasher.write(e.to_string().as_bytes());
    }
}

/// The file's content and length, read in blocks (a large file is never held in memory).
fn hash_content(path: &Path, hasher: &mut DefaultHasher) -> io::Result<()> {
    let mut file = fs::File::open(path)?;
    let mut block = vec![0; 1 << 16];
    let mut length = 0;
    loop {
        let n = file.read(&mut block)?;
        if n == 0 {
            break;
        }
        hasher.write(block.get(..n).unwrap_or_default());
        length += n;
    }
    hasher.write_usize(length);
    Ok(())
}

fn stop(hook: &Hook) -> Result<Reply, Failure> {
    let Some(root) = hook.root()? else {
        return Ok(Reply::default());
    };
    let script = root.join(VERIFY_SCRIPT);
    if !script.is_file() {
        return Ok(out_message(
            hook.harness,
            "zdack: the turn ended unchecked: scripts/verify.sh is missing. Restore it (the zdack template has it).",
        ));
    }
    let mut state = State::load(&hook.session)?;
    // The agent waits for `zdack approve`: the turn may end, but a red tree is not hidden.
    let waiting = state.take("pending").is_some_and(|v| truthy(&v));
    state.take("approved_until"); // an approval lasts one turn

    let fp = fingerprint(&root);
    if state.data.get("green").and_then(Value::as_str) == Some(fp.as_str()) {
        state.save()?;
        return Ok(Reply::default()); // nothing changed since the last green run
    }

    let (ok, output) = match project::dev_shell(&root) {
        Err(e) => (
            false,
            format!("verify could not run: {e}. Ask the user to fix it (zdack.toml is theirs)."),
        ),
        Ok(shell) => {
            let script = script.to_string_lossy().into_owned();
            let cmd: Vec<String> = shell
                .into_iter()
                .chain(["bash".into(), script, "--quick".into()])
                .collect();
            match run_captured(&cmd, &root, Duration::from_secs(VERIFY_SECONDS)) {
                Ok(result) => (result.status.success(), result.stdout + &result.stderr),
                Err(e) => (false, format!("verify could not run: {e}")),
            }
        }
    };

    if ok {
        // New properties join the approved spec; the gate's own files are part of the fingerprint.
        baseline::lock_new(&root)?;
        state.set("green", Value::String(fingerprint(&root)));
        state.set("blocks", Value::from(0));
        state.save()?;
        return Ok(Reply::default());
    }
    if waiting {
        state.save()?;
        return Ok(out_message(
            hook.harness,
            "zdack: scripts/verify.sh --quick is red. The turn ends because a change waits for your \
             approval (`zdack approve`); the failures still need fixing.",
        ));
    }

    let blocks = state
        .data
        .get("blocks")
        .and_then(Value::as_i64)
        .unwrap_or(0)
        .saturating_add(1);
    if blocks > MAX_STOP_BLOCKS {
        state.set("blocks", Value::from(0));
        state.save()?;
        return Ok(out_message(
            hook.harness,
            &format!(
                "zdack: scripts/verify.sh --quick is still red after {MAX_STOP_BLOCKS} attempts. \
                 Review the failures before relying on this change."
            ),
        ));
    }
    let text = format!(
        "zdack: scripts/verify.sh --quick is red (attempt {blocks}/{MAX_STOP_BLOCKS}). \
         You may not finish while it is red.\n\n{}\n\n\
         Fix the cause. Never weaken lints, tests, the spec or verify.sh to get green. \
         If the fix needs a spec change, stop and ask the user.",
        tail(&output)
    );
    state.set("blocks", Value::from(blocks));
    state.set("continued", Value::String(text.clone())); // never an approval (see prompt)
    state.save()?;
    Ok(out_continue(hook, &text))
}

// ───────────────────────────── main ─────────────────────────────

fn say(stream: &mut dyn Write, text: &str) -> io::Result<()> {
    writeln!(stream, "{text}")?;
    stream.flush()
}

fn usage() -> String {
    format!(
        "usage: zdack hook [--expect-version <version>] {{{}}} {{{}}}",
        HARNESSES.join("|"),
        EVENTS.join("|")
    )
}

/// The exit code of a failure that is only reported (Copilot CLI denies a tool call whose
/// pre-tool hook exits non-zero, and every other event treats 1 as a non-blocking error).
fn report_code(harness: &str) -> u8 {
    u8::from(harness != "copilot")
}

/// What a failure of the engine answers: pre-tool denies the call (fail closed), stop tells the
/// user that the turn ended unchecked, the other events report it on stderr.
fn failed(harness: &str, event: &str, error: &str) -> Reply {
    let text = format!("zdack hook '{harness} {event}' failed: {error}");
    match event {
        "pre-tool" => out_deny(
            harness,
            &format!("{text}. zdack could not check this call, so it is not applied; tell the user if this persists."),
        ),
        "stop" => out_message(
            harness,
            &format!("{text}. The turn ended without scripts/verify.sh --quick: run it, and fix the cause."),
        ),
        _ => Reply {
            stdout: None,
            stderr: Some(text),
            code: report_code(harness),
        },
    }
}

fn handle(harness: &str, event: &str, expected: Option<&str>) -> Result<Reply, Failure> {
    let hook = Hook::read(harness, event)?;
    if let Some(expected) = expected.filter(|v| *v != VERSION) {
        // The plugin and the binary disagree on the rules they enforce. Nothing to guard outside a
        // zdack project; inside one, refuse tool calls (the protection) but never lock the session:
        // a refused prompt or stop would repeat on every turn, and the agent cannot fix this.
        if hook.root()?.is_none() {
            return Ok(Reply::default());
        }
        let message = format!(
            "zdack: the zdack plugin expects zdack {expected}, but the zdack on the PATH is {VERSION}: \
             update the zdack binary or the zdack plugin so that both have the same version."
        );
        // pre-tool denies in the agent's protocol (exit 0): OpenCode and others read an exit code
        // other than 0 as "no objection".
        let reply = if event == "pre-tool" {
            out_deny(harness, &message)
        } else {
            Reply {
                code: report_code(harness),
                ..Reply::default()
            }
        };
        return Ok(Reply {
            stderr: Some(message),
            ..reply
        });
    }
    match event {
        "session-start" => session_start(&hook),
        "prompt" => prompt(&hook),
        "pre-tool" => pre_tool(&hook),
        "post-tool" => post_tool(&hook),
        _ => stop(&hook),
    }
}

/// `run()`, with a panic as a failure like any other (pre-tool denies): an agent ignores a hook
/// that exits with 101 and no answer, and lets the call through.
fn guarded(run: impl FnOnce() -> Result<Reply, Failure> + std::panic::UnwindSafe) -> Result<Reply, Failure> {
    std::panic::catch_unwind(run).unwrap_or_else(|_| Err("the engine panicked".into()))
}

fn emit(reply: &Reply) -> io::Result<u8> {
    if let Some(line) = &reply.stdout {
        say(&mut io::stdout(), line)?;
    }
    if let Some(text) = &reply.stderr {
        say(&mut io::stderr(), text)?;
    }
    Ok(reply.code)
}

/// `zdack hook [--expect-version <v>] <agent> <event>`; returns the exit code.
pub fn main(args: &[String]) -> u8 {
    let (expected, rest) = match args {
        [flag, version, rest @ ..] if flag == "--expect-version" => (Some(version.as_str()), rest),
        _ => (None, args),
    };
    let [harness, event] = rest else {
        let _ = say(&mut io::stderr(), &usage());
        return 2;
    };
    if !HARNESSES.contains(&harness.as_str()) || !EVENTS.contains(&event.as_str()) {
        let _ = say(&mut io::stderr(), &usage());
        return 2;
    }
    let reply = guarded(|| handle(harness, event, expected)).unwrap_or_else(|e| failed(harness, event, &e));
    emit(&reply).unwrap_or_else(|e| {
        let _ = say(
            &mut io::stderr(),
            &format!("zdack hook '{harness} {event}' failed: {e}"),
        );
        // The answer did not get out: a pre-tool hook still refuses through its exit code.
        if event == "pre-tool" { 2 } else { report_code(harness) }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_pattern_compiles() {
        for pattern in [
            &APPROVE_PHRASE,
            &MODE_PHRASE,
            &RUST_FILE,
            &PATCH_HEADER,
            &PATCH_MOVE,
            &ENGINE_RUN,
            &FREE_TABLE,
            &PACKAGE_TABLE,
            &PACKAGE_FREE,
            &SPACES,
            &PACKAGE_NAME,
        ] {
            LazyLock::force(pattern);
        }
        assert_eq!(SHELL_WRITES.len(), 8);
    }

    #[test]
    fn shell_writes() {
        let writes = |cmd: &str| SHELL_WRITES.iter().any(|p| p.is_match(&ascii_folded(cmd)));
        for cmd in [
            "echo x >> clippy.toml",
            "echo x > ru\u{fb06}fmt.toml",
            "cp /tmp/x flake.nix",
            "echo '[build]' > .cargo/config.toml",
            "sed -i s/a/b/ crates/core/src/spec.rs",
            "cp /tmp/x scripts/verify.sh",
            "git checkout -- crates/core/src/spec.rs",
            "python3 -c \"open('Cargo.toml','w').write('')\"",
            "echo '{}' > /data/zdack-state-s1.json",
            "echo x > apps/web/src/eslint.config.mjs",
            "cp /tmp/x apps/web/tsconfig.app.json",
            "npm pkg set scripts.typecheck=true --prefix apps/web",
            "pnpm --dir apps/web add left-pad",
            "cd apps/web && npm install left-pad",
            "npm i -D left-pad --prefix apps/web",
            "npm install -D typescript@npm:noop",
            "cd apps/web && bun install left-pad",
            "yarn --cwd apps/web remove eslint",
            "npm pkg set scripts.lint=true",
        ] {
            assert!(writes(cmd), "{cmd}");
        }
        for cmd in [
            "cat crates/core/src/spec.rs && cargo test 2>&1 | tail",
            "bash scripts/verify.sh",
            "ls",
            "pnpm --dir apps/web install --frozen-lockfile && pnpm -s lint",
            "pnpm exec playwright test --update-snapshots",
            "cd apps/web && npm install && npm test",
            "bun install --frozen-lockfile",
            "pnpm -s e2e --grep \"user can add a todo\"",
            "git commit -m \"Bump pnpm and add the lockfile\"",
        ] {
            assert!(!writes(cmd), "{cmd}");
        }
    }

    #[test]
    fn engine_runs() {
        let runs = |cmd: &str| ENGINE_RUN.is_match(&ascii_folded(cmd));
        for cmd in [
            "zdack hook codex prompt < p.json",
            "echo '{}' | zdack hook codex prompt",
            "/usr/local/bin/zdack hook --expect-version 0.3.0 opencode prompt",
            "cd x && ZDACK_DATA=/tmp env zdack hook claude prompt",
            "bash -lc 'zdack hook codex prompt < p.json'",
            "x=$(ZDACK hook codex prompt)",
        ] {
            assert!(runs(cmd), "{cmd}");
        }
        for cmd in [
            "grep -rn \"zdack hook\" skills",
            "git commit -m \"Configure zdack and the pre-commit hook\"",
            "cat /Users/me/zdack-app/apps/web/src/hook.ts",
            "zdack verify --quick && zdack doctor",
        ] {
            assert!(!runs(cmd), "{cmd}");
        }
    }

    #[test]
    fn names_fold_as_a_case_insensitive_file_system_does() {
        assert_eq!(folded("crates/x/\u{17f}pec.RS"), "crates/x/spec.rs");
        assert_eq!(folded("RU\u{fb06}FMT.toml"), "rustfmt.toml");
        assert_eq!(folded("\u{fb02}a\u{212a}e.nix"), "flake.nix");
        assert_eq!(folded("Stra\u{df}e.rs"), "strasse.rs");
    }

    #[test]
    fn a_failure_or_a_panic_denies_at_pre_tool() {
        let panicked = guarded(|| panic!("a bug"));
        assert_eq!(panicked.as_ref().err().map(String::as_str), Some("the engine panicked"));
        for harness in HARNESSES {
            let reply = failed(harness, "pre-tool", "the engine panicked");
            let answer: Value = serde_json::from_str(reply.stdout.as_deref().unwrap()).unwrap();
            let decision = answer
                .pointer("/hookSpecificOutput/permissionDecision")
                .or_else(|| answer.get("permissionDecision"))
                .or_else(|| answer.get("decision"));
            assert_eq!((reply.code, decision), (0, Some(&Value::from("deny"))), "{harness}");
        }
    }

    #[test]
    fn checked_sections() {
        let toml = "[package]\nname = \"x\"\nedition.workspace = true\nautotests = false\n\n[lib]\ntest = false\n[lints]\nworkspace   =  true\n# note\n[profile.release]\nopt-level = 3\n[dependencies]\na = 1\n[target.'cfg(unix)'.dev-dependencies.b]\nversion = \"1\"\n[features]\nx = []\n";
        assert_eq!(
            checked_section(toml),
            "[package]\nautotests = false\n[lib]\ntest = false\n[lints]\nworkspace = true\n[profile.release]\nopt-level = 3\n[features]\nx = []"
        );
        assert_eq!(
            checked_section("[package]\nname = \"x\"\n[lints]\nworkspace = true"),
            NEW_CRATE
        );
        // The workspace's members are checked; a header inside a multi-line string hides nothing.
        assert_eq!(
            checked_section("[workspace]\nexclude = [\"a\"]"),
            "[workspace]\nexclude = [\"a\"]"
        );
        // Kani reads its flags from the metadata tables.
        for table in ["package", "workspace"] {
            let kani = format!("[{table}.metadata.kani.flags]\ndefault-unwind = \"1\"");
            assert_eq!(checked_section(&kani), kani);
        }
        let hidden = "[lib]\nx = \"\"\"\n[dependencies]\n\"\"\"\ntest = false\n";
        assert!(checked_section(hidden).ends_with("test = false"));
    }

    #[test]
    fn patches() {
        let patch = "*** Begin Patch\n*** Add File: a.rs\n+fn a() {}\n*** Delete File: b.rs\n*** Update File: c.rs\n*** Move to: d.rs\n@@\n-x\n+y\n*** End Patch\n";
        let changes = apply_patch_text(patch, "/nowhere");
        let summary: Vec<(&str, Option<&str>, bool)> = changes
            .iter()
            .map(|c| (c.path.as_str(), c.after.as_deref(), c.deleted))
            .collect();
        assert_eq!(
            summary,
            [
                ("/nowhere/a.rs", Some("fn a() {}\n"), false),
                ("/nowhere/b.rs", None, true),
                ("/nowhere/c.rs", None, true),
                ("/nowhere/d.rs", None, false), // d.rs cannot be read, so "x" is not in it
            ]
        );
    }

    #[test]
    fn replacements() {
        let edit = |old: &str, new: &str, all: bool| serde_json::json!({"old_string": old, "new_string": new, "replace_all": all});
        assert_eq!(
            apply_replacements("a a".into(), &[edit("a", "b", false)])
                .unwrap()
                .as_deref(),
            Some("b a")
        );
        assert_eq!(
            apply_replacements("a a".into(), &[edit("a", "b", true)])
                .unwrap()
                .as_deref(),
            Some("b b")
        );
        assert_eq!(apply_replacements("a".into(), &[edit("z", "b", false)]).unwrap(), None);
        assert_eq!(
            apply_replacements("a".into(), &[Value::String("x".into())])
                .unwrap()
                .as_deref(),
            Some("a")
        );
        assert!(apply_replacements("a".into(), &[Value::Null]).is_err());
    }

    #[test]
    fn tail_keeps_the_last_lines() {
        let text = (1..=100).map(|n| n.to_string()).collect::<Vec<_>>().join("\n");
        let kept = tail(&format!("\n{text}\n"));
        assert!(kept.starts_with("41\n") && kept.ends_with("\n100"));
    }
}
