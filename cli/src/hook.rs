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
//! A failure of the engine itself fails closed where it guards: pre-tool denies the call with the
//! reason (so does a payload that cannot be read). At stop the user is told that the turn ended
//! unchecked (blocking would never end while the failure lasts). The other events report it on
//! stderr and exit 1, a non-blocking error (Copilot: 0).
//!
//! These hooks are guard rails for a cooperative agent, not a sandbox.
//!
//! Environment: `ZDACK_DATA` overrides where per-session state is kept (default: the plugin data
//! directory the agent provides, else ~/.cache/zdack). `ZDACK_LOG=<file>` records every payload.
//!
//! This is a port of `hooks/zdack_hooks.py` with the same decisions, messages and state files,
//! except where it is stricter: the failures above; names compared case-insensitively (a
//! case-insensitive file system writes `Spec.rs` to `spec.rs`); a symbolic link checked by its
//! own name and by its target's; a link loop resolved like Python's non-strict resolve. Where
//! the Python engine crashes (a dangling `*.rs` link, output that is not UTF-8), this one goes on.

use crate::process::run_captured;
use crate::project::{self, VERSION, regex};
use crate::py::{self, SPACE, first, get_truthy, object, quote, to_str, truthy};
use regex::Regex;
use serde_json::{Map, Value};
use std::collections::BTreeSet;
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

const RULE_FILES: [&str; 7] = [
    "zdack.toml",
    "clippy.toml",
    "deny.toml",
    "rustfmt.toml",
    "rust-toolchain.toml",
    ".cargo/mutants.toml",
    "scripts/verify.sh",
];
/// A TypeScript shell's rules, wherever the shell lives: the compiler's and the linter's settings,
/// the rules' teeth, the page's Content Security Policy (vite.config.ts), the browser tests'
/// settings and the dependency policy (references/shell-web.md).
const WEB_RULE_NAMES: [&str; 5] = [
    "tsconfig.json",
    "eslint.config.js",
    "vite.config.ts",
    "playwright.config.ts",
    "pnpm-workspace.yaml",
];
const TEETH_DIR: &str = "teeth";
const PROTECTED: &str = r"(?i:spec\.rs|zdack\.toml|clippy\.toml|deny\.toml|rustfmt\.toml|rust-toolchain\.toml|mutants\.toml|verify\.sh|Cargo\.toml|tsconfig\.json|eslint\.config\.js|vite\.config\.ts|playwright\.config\.ts|pnpm-workspace\.yaml|teeth/|zdack-state-)";

static APPROVE_PHRASE: LazyLock<Regex> = LazyLock::new(|| regex(&format!(r"(?i)\bzdack[{SPACE}]+approve\b")));
/// Shell commands that WRITE to a protected file. Reading or running them is fine.
static SHELL_WRITES: LazyLock<Vec<Regex>> = LazyLock::new(|| {
    let (s, p) = (SPACE, PROTECTED);
    [
        format!(r#">>?[{s}]*['"]?[^{s}'";|&]*{p}"#),
        format!(r"\b(sed|perl)\b[^;|&]*[{s}]-i[^;|&]*{p}"),
        format!(r"\b(tee|mv|cp|rm|truncate|install|ln|dd)\b[^;|&]*{p}"),
        format!(r"\bgit[{s}]+(checkout|restore|apply|stash|reset)\b[^;|&]*{p}"),
        format!(r"\b(python3?|node|ruby|bun|deno)\b[^;|&]*{p}[^;|&]*(write|open\(|>)"),
        format!(r"\*\*\* (Add|Update|Delete) File:[^\n]*{p}"),
    ]
    .iter()
    .map(|pattern| regex(pattern))
    .collect()
});
static RUST_FILE: LazyLock<Regex> = LazyLock::new(|| regex(r"(\.rs|/Cargo\.toml|^Cargo\.toml)\n?\z"));
static PATCH_HEADER: LazyLock<Regex> = LazyLock::new(|| regex(r"^\*\*\* (Add|Update|Delete) File: (.+)\z"));
static PATCH_MOVE: LazyLock<Regex> = LazyLock::new(|| regex(r"^\*\*\* Move to: (.+)\z"));
static LINT_HEADER: LazyLock<Regex> = LazyLock::new(|| regex(r"^\[(workspace\.)?(lints|profile)"));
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
    /// Why the payload could not be read (then `data` is empty); pre-tool denies such a call
    /// wherever it runs, because the payload names the project.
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
            let line = object([
                ("harness", quote(harness)),
                ("event", quote(event)),
                ("data", py::dumps(&Value::Object(data.clone()))),
            ]);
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
            // Python looks the keys up in whatever the edit is: a string or a list without them
            // changes nothing, anything else (or one that has them) is an error.
            Value::String(s) if !keys().any(|k| s.contains(k)) => continue,
            Value::Array(a) if !keys().any(|k| a.iter().any(|item| item.as_str() == Some(k))) => continue,
            other => return Err(format!("an edit is not an object: {}", py::repr(other))),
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
            let file = py::join_path(cwd, py::strip(header.get(2).map(|m| m.as_str()).unwrap_or_default()));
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
            change.path = py::join_path(cwd, py::strip(target.as_str()));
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
    let resolve = |raw: &Value| py::join_path(&hook.cwd, &to_str(raw));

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
                files: vec![FileChange::unknown(resolve(raw))],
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
        let path = resolve(raw);
        if is_write {
            let after = first(&ti, &["content", "file_text"]).map(to_str).unwrap_or_default();
            return Ok(Some(Action {
                files: vec![FileChange {
                    path,
                    after: Some(after),
                    deleted: false,
                }],
                command: None,
            }));
        }
        let edits = if is_multi {
            match ti.get("edits") {
                Some(Value::Array(edits)) => edits.clone(),
                _ => Vec::new(),
            }
        } else {
            vec![Value::Object(ti.clone())]
        };
        let after = apply_replacements(py::read_text(&path), &edits)?;
        return Ok(Some(Action {
            files: vec![FileChange {
                path,
                after,
                deleted: false,
            }],
            command: None,
        }));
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

/// Lower case, for names on file systems that ignore case (macOS, Windows by default).
fn folded(name: &std::ffi::OsStr) -> String {
    name.to_string_lossy().to_lowercase()
}

/// The path of `resolved` inside `root`, `/`-separated; None if outside. Case-insensitive: on a
/// case-sensitive file system that only treats a few more paths as inside.
fn relative(root: &Path, resolved: &Path) -> Option<String> {
    let mut parts = resolved.iter();
    for part in root {
        if folded(parts.next()?) != folded(part) {
            return None;
        }
    }
    let rest: Vec<String> = parts.map(|part| part.to_string_lossy().into_owned()).collect();
    Some(if rest.is_empty() { ".".into() } else { rest.join("/") })
}

/// Everything that can weaken the rules in a Cargo.toml: lints and profiles.
fn lint_section(text: &str) -> String {
    let mut keep = Vec::new();
    let mut active = false;
    for line in py::splitlines(text) {
        let stripped = py::strip(line);
        if stripped.starts_with('[') {
            active = LINT_HEADER.is_match(stripped);
        }
        if active && !stripped.is_empty() && !stripped.starts_with('#') {
            keep.push(SPACES.replace_all(stripped, " ").into_owned());
        }
    }
    keep.join("\n")
}

/// A new crate's Cargo.toml that inherits the workspace lints.
const INHERIT_LINTS: &str = "[lints]\nworkspace = true";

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
                return Err(format!(
                    "the state {} is not an object: {}",
                    file.display(),
                    py::repr(&other)
                ));
            }
            Ok(Err(_)) | Err(_) => Map::new(),
        };
        Ok(Self { file, data })
    }

    fn save(&self) -> Result<(), Failure> {
        fs::write(&self.file, py::dumps(&Value::Object(self.data.clone())))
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
    fn json(line: String) -> Self {
        Self {
            stdout: Some(line),
            ..Self::default()
        }
    }
}

fn hook_specific(event_name: &str, entries: Vec<(&str, String)>) -> String {
    object([(
        "hookSpecificOutput",
        object([("hookEventName", quote(event_name))].into_iter().chain(entries)),
    )])
}

fn out_context(hook: &Hook, text: &str, event_name: &str) -> Reply {
    let text = quote(text);
    Reply::json(match hook.harness {
        "vibe" => object([("hook_specific_output", object([("additional_context", text)]))]),
        "opencode" => object([("context", text)]),
        "copilot" => object([("additionalContext", text)]),
        _ => hook_specific(event_name, vec![("additionalContext", text)]),
    })
}

fn out_deny(harness: &str, reason: &str) -> Reply {
    let (deny, reason) = (quote("deny"), quote(reason));
    Reply::json(match harness {
        "claude" | "codex" => hook_specific(
            "PreToolUse",
            vec![("permissionDecision", deny), ("permissionDecisionReason", reason)],
        ),
        "copilot" => object([("permissionDecision", deny), ("permissionDecisionReason", reason)]),
        _ => object([("decision", deny), ("reason", reason)]),
    })
}

fn out_ask(reason: &str) -> Reply {
    Reply::json(hook_specific(
        "PreToolUse",
        vec![
            ("permissionDecision", quote("ask")),
            ("permissionDecisionReason", quote(reason)),
        ],
    ))
}

fn out_feedback(hook: &Hook, text: &str) -> Reply {
    let text = quote(text);
    Reply::json(match hook.harness {
        "claude" | "codex" => object([("decision", quote("block")), ("reason", text)]),
        "gemini" => hook_specific("AfterTool", vec![("additionalContext", text)]),
        "copilot" => object([("additionalContext", text)]),
        "vibe" => object([("hook_specific_output", object([("additional_context", text)]))]),
        _ => object([("feedback", text)]),
    })
}

fn out_continue(hook: &Hook, text: &str) -> Reply {
    let text = quote(text);
    Reply::json(match hook.harness {
        "claude" | "codex" | "copilot" => object([("decision", quote("block")), ("reason", text)]),
        "gemini" | "vibe" => object([("decision", quote("deny")), ("reason", text)]),
        _ => object([("continue", text)]),
    })
}

fn out_message(harness: &str, text: &str) -> Reply {
    match harness {
        "vibe" => Reply::json(object([("system_message", quote(text))])),
        "opencode" => Reply::json(object([("message", quote(text))])),
        // No message field: exit code 2 shows stderr to the user as a warning.
        "copilot" => Reply {
            stdout: None,
            stderr: Some(text.into()),
            code: 2,
        },
        _ => Reply::json(object([("systemMessage", quote(text))])),
    }
}

// ───────────────────────────── guard ─────────────────────────────

/// What this call would change that needs approval, and whether it is forbidden outright.
///
/// A file counts by its name as written and by the name of what it resolves to (a symbolic link
/// to spec.rs is the spec), compared case-insensitively.
fn violations(root: &Path, action: &Action) -> Result<(Vec<String>, bool), Failure> {
    let mut found = Vec::new();
    for change in &action.files {
        let target = resolved(&change.path)?;
        let written = py::path_name(&change.path);
        let both = [
            written.to_lowercase(),
            target.file_name().map(folded).unwrap_or_default(),
        ];
        let named = |name: &str| both.iter().any(|n| n == name);
        if both.iter().any(|n| n.starts_with(STATE_PREFIX)) {
            return Ok((vec![format!("zdack's own state ({written})")], true));
        }
        let Some(rel) = relative(root, &target) else {
            continue;
        };
        let lower = rel.to_lowercase();
        let parent_parts = lower.rsplit_once('/').map_or("", |(parent, _)| parent);
        if named("spec.rs") {
            found.push(format!("the SPECIFICATION ({rel})"));
        } else if RULE_FILES.contains(&lower.as_str())
            || WEB_RULE_NAMES.iter().any(|name| named(name))
            || parent_parts.split('/').any(|part| part == TEETH_DIR)
        {
            found.push(format!("a RULE file ({rel})"));
        } else if named("cargo.toml") {
            let is_new = !Path::new(&change.path).exists();
            let before = lint_section(&py::read_text(&change.path));
            let after = change
                .after
                .as_deref()
                .map(|after| lint_section(if change.deleted { "" } else { after }));
            if is_new
                && after
                    .as_deref()
                    .is_some_and(|after| after.is_empty() || after == INHERIT_LINTS)
            {
                continue; // a new crate that inherits the workspace lints
            }
            if after.as_ref() != Some(&before) {
                found.push(format!("a RULE file ({rel}, lints or profile)"));
            }
        }
    }
    if let Some(command) = action.command.as_deref().filter(|c| !c.is_empty())
        && SHELL_WRITES.iter().any(|pattern| pattern.is_match(command))
    {
        if command.to_lowercase().contains(STATE_PREFIX) {
            return Ok((vec!["zdack's own state".into()], true));
        }
        found.push("a protected file (spec.rs, a rule file or Cargo.toml) through the shell".into());
    }
    Ok((found, false))
}

fn ask_reason(targets: &[String]) -> String {
    let what = targets.join("; ");
    if targets.iter().any(|t| t.starts_with("the SPECIFICATION")) {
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
    Ok(out_context(hook, &text, "SessionStart"))
}

fn prompt(hook: &Hook) -> Result<Reply, Failure> {
    let root = hook.root()?;
    let text = get_truthy(&hook.data, &["prompt", "text"])
        .map(to_str)
        .unwrap_or_default();
    if root.is_none() || !APPROVE_PHRASE.is_match(&text) {
        return Ok(Reply::default());
    }
    let mut state = State::load(&hook.session)?;
    let until = serde_json::Number::from_f64(now() + APPROVAL_SECONDS).map_or(Value::Null, Value::Number);
    state.set("approved_until", until);
    state.take("pending");
    state.save()?;
    Ok(out_context(
        hook,
        "zdack: the user approved the spec or rule change you proposed. Apply exactly the change \
         you described, nothing more. The approval ends with this turn.",
        if hook.harness == "gemini" {
            "BeforeAgent"
        } else {
            "UserPromptSubmit"
        },
    ))
}

fn pre_tool(hook: &Hook) -> Result<Reply, Failure> {
    if let Some(why) = &hook.unreadable {
        // Not even the project is known (its `cwd` is in the payload): deny, as every failure.
        return Err(why.clone());
    }
    let Some(root) = hook.root()? else {
        return Ok(Reply::default());
    };
    let Some(action) = action_of(hook)? else {
        return Ok(Reply::default());
    };
    let (targets, forbidden) = violations(&root, &action)?;
    if let (true, Some(target)) = (forbidden, targets.first()) {
        return Ok(out_deny(
            hook.harness,
            &format!("zdack: {target} is managed by the zdack hooks and must not be changed by the agent."),
        ));
    }
    if targets.is_empty() {
        return Ok(Reply::default());
    }
    if ASKS_NATIVELY.contains(&hook.harness) {
        return Ok(out_ask(&ask_reason(&targets)));
    }
    let mut state = State::load(&hook.session)?;
    if state.approved() {
        return Ok(Reply::default());
    }
    state.set("pending", Value::Bool(true));
    state.save()?;
    Ok(out_deny(hook.harness, &approval_reason(&targets)))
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
        if relative(&root, &real).is_some() && RUST_FILE.is_match(&change.path) {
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

const SKIP_DIRS: [&str; 7] = [
    "target",
    ".git",
    "node_modules",
    "build",
    ".gradle",
    "mutants.out",
    "mutants.out.old",
];
const FINGERPRINT_SUFFIXES: [&str; 5] = [".rs", ".toml", ".sh", ".stderr", ".lock"];

/// Size and modification time of every file the checks read, as one hash. Only a cache key for
/// "nothing changed since the last green run", so no cryptographic hash is needed (a new Rust
/// version may hash differently: that costs one extra verify run).
fn fingerprint(root: &Path) -> String {
    let mut lines = String::new();
    fingerprint_dir(root, root, &mut lines);
    let mut hasher = DefaultHasher::new();
    hasher.write(lines.as_bytes());
    format!("{:016x}", hasher.finish())
}

/// One directory of `os.walk(root)`: its files in name order, then its subdirectories (not
/// symbolic links to directories) in name order.
fn fingerprint_dir(root: &Path, dir: &Path, lines: &mut String) {
    let Ok(entries) = fs::read_dir(dir) else { return };
    let (mut dirs, mut files) = (Vec::new(), Vec::new());
    for entry in entries.flatten() {
        if fs::metadata(entry.path()).is_ok_and(|m| m.is_dir()) {
            dirs.push(entry.file_name());
        } else {
            files.push(entry.file_name());
        }
    }
    files.sort();
    dirs.retain(|d| !SKIP_DIRS.iter().any(|skip| d == skip));
    dirs.sort();
    for name in files {
        if !FINGERPRINT_SUFFIXES
            .iter()
            .any(|suffix| name.to_string_lossy().ends_with(suffix))
        {
            continue;
        }
        let path = dir.join(&name);
        let rel = path.strip_prefix(root).unwrap_or(&path).to_string_lossy().into_owned();
        // A file that cannot be read (a dangling link) still counts, so the gate keeps running.
        let line = match fs::metadata(&path) {
            Ok(meta) => format!("{rel}:{}:{}\n", meta.len(), mtime_ns(&meta)),
            Err(e) => format!("{rel}:{e}\n"),
        };
        lines.push_str(&line);
    }
    for name in dirs {
        let path = dir.join(&name);
        if !fs::symlink_metadata(&path).is_ok_and(|m| m.file_type().is_symlink()) {
            fingerprint_dir(root, &path, lines);
        }
    }
}

/// `st_mtime_ns`: nanoseconds since the epoch, negative before it.
fn mtime_ns(meta: &fs::Metadata) -> i128 {
    match meta.modified().map(|t| t.duration_since(UNIX_EPOCH)) {
        Ok(Ok(after)) => i128::try_from(after.as_nanos()).unwrap_or(i128::MAX),
        Ok(Err(before)) => -i128::try_from(before.duration().as_nanos()).unwrap_or(i128::MAX),
        Err(_) => 0,
    }
}

fn stop(hook: &Hook) -> Result<Reply, Failure> {
    let Some(root) = hook.root()? else {
        return Ok(Reply::default());
    };
    let script = root.join("scripts").join("verify.sh");
    if !script.is_file() {
        return Ok(Reply::default());
    }
    let mut state = State::load(&hook.session)?;
    let waiting = state.take("pending").is_some_and(|v| truthy(&v));
    state.take("approved_until"); // an approval lasts one turn
    if waiting {
        state.save()?;
        return Ok(Reply::default()); // the agent is waiting for `zdack approve`: let the turn end
    }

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
        state.set("green", Value::String(fp));
        state.set("blocks", Value::from(0));
        state.save()?;
        return Ok(Reply::default());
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
    state.set("blocks", Value::from(blocks));
    state.save()?;
    Ok(out_continue(
        hook,
        &format!(
            "zdack: scripts/verify.sh --quick is red (attempt {blocks}/{MAX_STOP_BLOCKS}). \
             You may not finish while it is red.\n\n{}\n\n\
             Fix the cause. Never weaken lints, tests, the spec or verify.sh to get green. \
             If the fix needs a spec change, stop and ask the user.",
            tail(&output)
        ),
    ))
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
        return Ok(Reply {
            stdout: None,
            stderr: Some(format!(
                "zdack: the zdack plugin expects zdack {expected}, but the zdack on the PATH is {VERSION}: \
                 update the zdack binary or the zdack plugin so that both have the same version."
            )),
            code: if event == "pre-tool" { 2 } else { report_code(harness) },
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
    let reply = handle(harness, event, expected).unwrap_or_else(|e| failed(harness, event, &e));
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
            &RUST_FILE,
            &PATCH_HEADER,
            &PATCH_MOVE,
            &LINT_HEADER,
            &SPACES,
            &PACKAGE_NAME,
        ] {
            LazyLock::force(pattern);
        }
        assert_eq!(SHELL_WRITES.len(), 6);
    }

    #[test]
    fn shell_writes() {
        let writes = |cmd: &str| SHELL_WRITES.iter().any(|p| p.is_match(cmd));
        for cmd in [
            "echo x >> clippy.toml",
            "sed -i s/a/b/ crates/core/src/spec.rs",
            "cp /tmp/x scripts/verify.sh",
            "git checkout -- crates/core/src/spec.rs",
            "python3 -c \"open('Cargo.toml','w').write('')\"",
            "echo '{}' > /data/zdack-state-s1.json",
        ] {
            assert!(writes(cmd), "{cmd}");
        }
        for cmd in [
            "cat crates/core/src/spec.rs && cargo test 2>&1 | tail",
            "bash scripts/verify.sh",
            "ls",
        ] {
            assert!(!writes(cmd), "{cmd}");
        }
    }

    #[test]
    fn lint_sections() {
        let toml = "[package]\nname = \"x\"\n\n[lints]\nworkspace   =  true\n# note\n[profile.release]\nopt-level = 3\n[dependencies]\na = 1\n";
        assert_eq!(
            lint_section(toml),
            "[lints]\nworkspace = true\n[profile.release]\nopt-level = 3"
        );
        assert_eq!(lint_section("[lints]\nworkspace = true"), INHERIT_LINTS);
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
