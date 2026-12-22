//! zdack: the hook engine every agent adapter calls, and two commands for the user.
//!
//! ```text
//! zdack hook [--expect-version <v>] <agent> <event>   the hook engine (payload on stdin)
//! zdack verify [verify.sh arguments]                  scripts/verify.sh of this project
//! zdack spec check                                    every spec.rs against what the user approved
//! zdack spec mode                                     draft or normal
//! zdack proofs <dir>...                               contracts have harnesses, assumptions a reason
//! zdack assumed <dir>...                              the E… assumptions about programs outside
//! zdack doctor                                        what this project needs, and whether it is there
//! zdack --version
//! ```

mod baseline;
mod compare;
mod hook;
mod process;
mod project;
mod proofs;
mod py;

use project::{VERSION, Version};
use std::cmp::Ordering;
use std::fmt::Write as _;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, ExitStatus};

const USAGE: &str = "usage: zdack <command>

  hook [--expect-version <v>] <agent> <event>
                     the hook engine the zdack plugin runs (payload on stdin)
  verify [args]      run scripts/verify.sh of this project (in its dev shell)
  spec check         compare every spec.rs with what the user approved
  spec mode          print the project's mode: draft or normal
  proofs <dir>...    check that contracts have harnesses and assumptions a reason
  assumed <dir>...   list what the specs take for granted about programs outside
  doctor             report this project's zdack version, dev shell and tools
  --version          print the version";

fn say(text: &str) {
    let _ = writeln!(io::stdout(), "{text}");
}

fn warn(text: &str) {
    let _ = writeln!(io::stderr(), "{text}");
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let code = match args.split_first() {
        Some((command, rest)) if command == "hook" => hook::main(rest),
        Some((command, rest)) if command == "verify" => verify(rest),
        Some((command, [what])) if command == "spec" && what == "check" => spec_check(),
        Some((command, [what])) if command == "spec" && what == "mode" => spec_mode(),
        Some((command, dirs)) if command == "proofs" && !dirs.is_empty() => proof_check(dirs),
        Some((command, dirs)) if command == "assumed" && !dirs.is_empty() => assumed(dirs),
        Some((command, [])) if command == "doctor" => doctor(),
        Some((flag, [])) if flag == "--version" || flag == "-V" => {
            say(&format!("zdack {VERSION}"));
            0
        }
        Some((flag, [])) if flag == "--help" || flag == "-h" || flag == "help" => {
            say(USAGE);
            0
        }
        _ => {
            warn(USAGE);
            2
        }
    };
    ExitCode::from(code)
}

/// The project around the current directory, or a message why there is none.
fn current_root() -> Result<PathBuf, String> {
    let cwd = std::env::current_dir().map_err(|e| format!("zdack: the current directory cannot be read: {e}"))?;
    let cwd = cwd.to_string_lossy();
    match project::find_root(&cwd) {
        Ok(Some(root)) => Ok(root),
        Ok(None) => Err(format!(
            "zdack: no zdack.toml in {cwd} or above it: this is not a zdack project."
        )),
        Err(e) => Err(format!("zdack: {cwd} cannot be resolved: {e}")),
    }
}

/// `zdack proofs <dir>…`: exit 1 for a contract without a harness or an assumption without a reason.
fn proof_check(dirs: &[String]) -> u8 {
    match proofs::check(dirs) {
        Ok((text, ok)) => {
            say(&text);
            u8::from(!ok)
        }
        Err(message) => {
            warn(&format!("zdack: {message}"));
            2
        }
    }
}

/// `zdack assumed <dir>…`: exit 2 for an entry that cannot be read.
fn assumed(dirs: &[String]) -> u8 {
    match proofs::assumed(dirs) {
        Ok(text) => {
            if !text.is_empty() {
                say(&text);
            }
            0
        }
        Err(message) => {
            warn(&format!("zdack: {message}"));
            2
        }
    }
}

/// `zdack spec mode`: `draft` or `normal`, for scripts/verify.sh.
fn spec_mode() -> u8 {
    match current_root().and_then(|root| baseline::is_draft(&root)) {
        Ok(draft) => {
            say(if draft { "draft" } else { "normal" });
            0
        }
        Err(message) => {
            warn(&message);
            2
        }
    }
}

/// `zdack spec check`: exit 1 when an approved item is not what was approved.
fn spec_check() -> u8 {
    match current_root() {
        Ok(root) => {
            let (text, stands) = baseline::check(&root);
            say(&text);
            u8::from(!stands)
        }
        Err(message) => {
            warn(&message);
            2
        }
    }
}

/// The exit code of a finished command, a signal as the shell reports it (128 + signal).
fn exit_code(status: ExitStatus) -> u8 {
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        if let Some(signal) = status.signal() {
            return u8::try_from(128 + signal).unwrap_or(1);
        }
    }
    status.code().map_or(1, |code| u8::try_from(code).unwrap_or(1))
}

/// `zdack verify [args]`: `[dev-shell...] bash scripts/verify.sh <args>` in the project root.
fn verify(args: &[String]) -> u8 {
    let root = match current_root() {
        Ok(root) => root,
        Err(message) => {
            warn(&message);
            return 2;
        }
    };
    if !root.join("scripts/verify.sh").is_file() {
        warn(&format!(
            "zdack: {} has no scripts/verify.sh (copy it from the zdack template).",
            root.display()
        ));
        return 2;
    }
    let shell = match project::dev_shell(&root) {
        Ok(shell) => shell,
        Err(e) => {
            warn(&format!("zdack: {e}. Fix it in zdack.toml."));
            return 2;
        }
    };
    let cmd: Vec<String> = shell
        .into_iter()
        .chain(["bash".into(), "scripts/verify.sh".into()])
        .chain(args.iter().cloned())
        .collect();
    let Some((program, rest)) = cmd.split_first() else {
        return 2;
    };
    match Command::new(program).args(rest).current_dir(&root).status() {
        Ok(status) => exit_code(status),
        Err(e) => {
            warn(&format!("zdack: {program} could not start: {e}"));
            if e.kind() == io::ErrorKind::NotFound { 127 } else { 126 }
        }
    }
}

/// When verify.sh needs a tool.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Need {
    /// Every mode, including `--quick` (the stop hook).
    Always,
    /// The normal mode and `--full`.
    Normal,
    /// Projects with a web shell (apps/web).
    Web,
    /// `--full` and `--mutants` only.
    Full,
}

/// The tools scripts/verify.sh runs, and the command that shows each one is there.
const TOOLS: [(&str, &str, Need); 12] = [
    ("cargo", "cargo --version", Need::Always),
    ("rustfmt", "cargo fmt --version", Need::Always),
    ("clippy", "cargo clippy --version", Need::Always),
    ("wasm-tools", "wasm-tools --version", Need::Normal),
    ("cargo-deny", "cargo deny --version", Need::Normal),
    ("node", "node --version", Need::Web),
    ("pnpm", "pnpm --version", Need::Web),
    ("wasm-bindgen", "wasm-bindgen --version", Need::Web),
    ("python3", "python3 --version", Need::Web),
    ("cargo-mutants", "cargo mutants --version", Need::Full),
    ("cargo-nextest", "cargo nextest --version", Need::Full),
    ("kani", "cargo kani --version", Need::Full),
];

/// The dev shell is code from the repository, and doctor and verify run it.
const TRUST: &str = "doctor and verify run it: use them only in projects you trust";

/// One bash script that tries every tool and prints `name<TAB>ok|missing<TAB>first line`.
fn tool_script(tools: &[(&str, &str, Need)]) -> String {
    let mut script = String::from(
        "check() { name=$1; shift; if out=$(\"$@\" 2>&1 </dev/null); then \
         printf '%s\\tok\\t%s\\n' \"$name\" \"${out%%$'\\n'*}\"; else printf '%s\\tmissing\\t\\n' \"$name\"; fi; }\n",
    );
    for (name, command, _) in tools {
        _ = writeln!(script, "check {name} {command}");
    }
    script
}

/// doctor's line about the project's version.
fn version_line(root: &Path) -> (bool, String) {
    let written = project::project_version(root);
    let shown = written.as_deref().unwrap_or(project::UNVERSIONED);
    let unversioned = if written.is_none() {
        " (no version in zdack.toml counts as it)"
    } else {
        ""
    };
    match (Version::parse(shown), Version::parse(VERSION)) {
        (Some(project), Some(binary)) => match project.cmp(&binary) {
            Ordering::Equal => (true, format!("version    {shown}, the same as this binary")),
            Ordering::Less => (
                true,
                format!(
                    "version    {shown}{unversioned}, older than this binary: run the upgrade skill (/zdack:upgrade) when you want to migrate"
                ),
            ),
            Ordering::Greater => (
                false,
                format!("version    {shown}, newer than this binary ({VERSION}): update zdack and the zdack plugin"),
            ),
        },
        _ => (
            false,
            format!(
                "version    {} in zdack.toml is not a version (X.Y.Z)",
                serde_json::Value::from(shown)
            ),
        ),
    }
}

/// doctor's line about the project's mode.
fn mode_line(root: &Path) -> (bool, String) {
    match baseline::is_draft(root) {
        Ok(true) => (
            true,
            format!(
                "mode       draft: {} (the message `zdack promote` approves the spec)",
                baseline::LABEL
            ),
        ),
        Ok(false) if baseline::exists(root) => (true, "mode       normal, with an approved spec".into()),
        Ok(false) => (
            false,
            "mode       normal, but nothing is approved yet: review the spec, then send your agent `zdack promote`"
                .into(),
        ),
        Err(e) => (false, format!("mode       {e}")),
    }
}

/// `zdack doctor`: a report that installs and changes nothing; exit 1 when something verify.sh needs
/// is missing or wrong. It runs the project's dev shell, which is code from the repository.
fn doctor() -> u8 {
    say(&format!("zdack {VERSION}"));
    let root = match current_root() {
        Ok(root) => root,
        Err(message) => {
            say(&format!("✗ {}", message.trim_start_matches("zdack: ")));
            return 1;
        }
    };
    say(&format!("✓ project    {}", root.display()));
    let mut problems = 0;
    let mut report = |ok: bool, text: String| {
        if !ok {
            problems += 1;
        }
        say(&format!("{} {text}", if ok { "✓" } else { "✗" }));
    };

    let version = version_line(&root);
    report(version.0, version.1);
    let mode = mode_line(&root);
    report(mode.0, mode.1);
    let shell = match project::dev_shell(&root) {
        Ok(shell) => shell,
        Err(e) => {
            report(false, format!("dev shell  {e}"));
            return 1;
        }
    };
    if shell.is_empty() {
        report(true, "dev shell  none: the checks run in this environment".into());
    } else {
        let shell = shell.join(" ");
        report(true, format!("dev shell  {shell} (from zdack.toml; {TRUST})"));
    }

    let web = root.join("apps/web").is_dir();
    let tools: Vec<_> = TOOLS
        .iter()
        .copied()
        .filter(|(_, _, need)| web || *need != Need::Web)
        .collect();
    let cmd: Vec<String> = shell
        .iter()
        .cloned()
        .chain(["bash".into(), "-c".into(), tool_script(&tools)])
        .collect();
    say(if shell.is_empty() {
        "tools"
    } else {
        "tools (in the dev shell)"
    });
    let Some((program, rest)) = cmd.split_first() else {
        return 1;
    };
    let output = match Command::new(program).args(rest).current_dir(&root).output() {
        Ok(output) => String::from_utf8_lossy(&output.stdout).into_owned(),
        Err(e) => {
            report(false, format!("{program} could not start: {e}"));
            return 1;
        }
    };
    for (name, _, need) in &tools {
        let line = output.lines().find_map(|line| line.strip_prefix(&format!("{name}\t")));
        let when = match need {
            Need::Always => "every run",
            Need::Normal => "the normal run and --full",
            Need::Web => "the web shell",
            Need::Full => "--full and --mutants only",
        };
        match line.and_then(|rest| rest.strip_prefix("ok\t")) {
            Some(version) => report(true, format!("  {name:<14} {version}")),
            // Missing --full tools are reported but do not fail the everyday checks.
            None if *need == Need::Full => say(&format!("-   {name:<14} missing (needed for {when})")),
            None => report(false, format!("  {name:<14} missing (needed for {when})")),
        }
    }
    u8::from(problems > 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_tool_script_reports_each_tool() {
        let script = tool_script(&[
            ("sh", "sh -c true", Need::Always),
            ("none", "no-such-zdack-tool", Need::Always),
        ]);
        let out = Command::new("bash").args(["-c", &script]).output().unwrap();
        let out = String::from_utf8(out.stdout).unwrap();
        assert_eq!(out, "sh\tok\t\nnone\tmissing\t\n");
    }

    #[test]
    fn exit_codes_pass_through() {
        let status = Command::new("sh").args(["-c", "exit 3"]).status().unwrap();
        assert_eq!(exit_code(status), 3);
        let status = Command::new("sh").args(["-c", "kill -TERM $$"]).status().unwrap();
        assert_eq!(exit_code(status), 143);
    }
}
