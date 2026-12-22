//! What the user approved, and the project's mode.
//!
//! `.zdack/approved/<path>` holds each `spec.rs` as the user approved it, at its path in the
//! project; `.zdack/approved/UNREVIEWED.md` names the properties that joined it without a
//! question (new ones only make the spec stronger). Only this program writes there: the hooks
//! refuse every other edit. The copies are committed with the project, so `scripts/verify.sh`
//! makes the comparison the hooks make, everywhere.
//!
//! `mode = "draft"` in the `[zdack]` table of zdack.toml marks a draft; no entry is the normal
//! mode. Only the user's own message switches it (see the hook engine's `prompt`).

use crate::compare::{self, Finding, Report};
use crate::project::{regex, zdack_entry};
use crate::py::{self, SPACE};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

pub const DIR: &str = ".zdack";
const APPROVED: &str = ".zdack/approved";
const UNREVIEWED: &str = ".zdack/approved/UNREVIEWED.md";
const UNREVIEWED_HEAD: &str = "# In force, not reviewed by you\n\n\
    Properties that were added since your last review. They only make the spec stronger, so zdack did not\n\
    ask. Changing or removing one asks you. `zdack promote` accepts them and empties this list.\n\n";
/// Where the agent records what it assumed in a draft.
pub const ASSUMPTIONS: &str = "assumptions.md";
pub const LABEL: &str = "UNREVIEWED SPECIFICATION";
/// Never a project's sources.
const SKIP_DIRS: [&str; 7] = [
    ".git",
    DIR,
    "target",
    "node_modules",
    "mutants.out",
    "mutants.out.old",
    ".gradle",
];

fn write(path: &Path, text: &str) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
    }
    fs::write(path, text).map_err(|e| format!("{}: {e}", path.display()))
}

// ───────────────────────────── mode ─────────────────────────────

/// Whether the project is a draft.
///
/// # Errors
/// A `mode` that is neither absent nor `"draft"`: never taken for one of the two.
pub fn is_draft(root: &Path) -> Result<bool, String> {
    match mode_entry(&py::read_text(&root.join("zdack.toml").to_string_lossy())).as_deref() {
        None => Ok(false),
        Some(value) if regex(&format!(r#"^["']draft["'][{SPACE}]*(#.*)?\z"#)).is_match(value) => Ok(true),
        Some(value) => Err(format!(
            "`mode = {value}` in zdack.toml is not a mode (`mode = \"draft\"`, or no entry for the normal mode)"
        )),
    }
}

/// The raw `mode` entry of the `[zdack]` table in the text of a zdack.toml.
pub fn mode_entry(toml: &str) -> Option<String> {
    zdack_entry(toml, "mode")
}

/// Writes or removes `mode = "draft"`.
fn set_draft(root: &Path, draft: bool) -> Result<(), String> {
    let path = root.join("zdack.toml");
    let text = py::read_text_strict(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    let header = regex(&format!(r"^[{SPACE}]*\[[{SPACE}]*zdack[{SPACE}]*\]"));
    let entry = regex(&format!(r"^[{SPACE}]*mode[{SPACE}]*="));
    let (mut out, mut inside, mut written) = (Vec::new(), false, false);
    for line in text.lines() {
        if line.trim_start().starts_with('[') {
            inside = header.is_match(line);
            out.push(line.to_string());
            if inside && draft && !written {
                out.push("mode = \"draft\"".into());
                written = true;
            }
            continue;
        }
        if !(inside && entry.is_match(line)) {
            out.push(line.to_string());
        }
    }
    if draft && !written {
        out.splice(0..0, ["[zdack]", "mode = \"draft\"", ""].map(String::from));
    }
    write(&path, &format!("{}\n", out.join("\n")))?;
    if is_draft(root)? == draft {
        Ok(())
    } else {
        Err("zdack.toml could not be changed: set `mode` in its [zdack] table by hand".into())
    }
}

// ───────────────────────────── the approved copies ─────────────────────────────

fn copy_of(root: &Path, rel: &str) -> PathBuf {
    root.join(APPROVED).join(rel)
}

/// Every `spec.rs` below `dir`, as paths relative to it.
fn specs_in(dir: &Path) -> Vec<String> {
    fn walk(base: &Path, dir: &Path, into: &mut Vec<String>) {
        let Ok(entries) = fs::read_dir(dir) else { return };
        for entry in entries.flatten() {
            let (path, name) = (entry.path(), entry.file_name());
            if entry.file_type().is_ok_and(|t| t.is_dir()) {
                if !SKIP_DIRS.iter().any(|skip| name == *skip) {
                    walk(base, &path, into);
                }
            } else if name == "spec.rs"
                && let Ok(rel) = path.strip_prefix(base)
            {
                into.push(rel.iter().map(|p| p.to_string_lossy()).collect::<Vec<_>>().join("/"));
            }
        }
    }
    let mut found = Vec::new();
    walk(dir, dir, &mut found);
    found.sort();
    found
}

/// Whether the user has approved anything in this project yet.
pub fn exists(root: &Path) -> bool {
    !specs_in(&root.join(APPROVED)).is_empty()
}

/// What makes `after` (a `spec.rs` at `rel`; `None`: removed) weaker than what was approved, or
/// new in a way that needs approval.
///
/// # Errors
/// A text that is not Rust.
pub fn judge(root: &Path, rel: &str, after: Option<&str>, draft: bool) -> Result<Report, String> {
    let copy = copy_of(root, rel);
    let whole = |what, source: Option<String>| Report {
        findings: vec![Finding {
            key: String::new(),
            label: format!("the whole file {rel}"),
            what,
            source,
        }],
        fresh: Vec::new(),
    };
    if copy.is_file() {
        let approved = py::read_text_strict(&copy).map_err(|e| format!("{}: {e}", copy.display()))?;
        return match after {
            Some(after) => compare::compare(&approved, after, draft).map_err(|e| format!("{rel}: {e}")),
            None => Ok(whole(compare::What::Removed, None)),
        };
    }
    let Some(after) = after else {
        return Ok(Report::default());
    };
    let labels = compare::labels(after).map_err(|e| format!("{rel}: spec.rs does not parse ({e})"))?;
    Ok(if draft {
        Report {
            findings: Vec::new(),
            fresh: labels,
        }
    } else {
        whole(compare::What::New, Some(after.into()))
    })
}

/// Item → its approved source, `None`: removed. The key `""` is the whole file.
pub type Changes = BTreeMap<String, Option<String>>;

/// Records exactly `changes` to the `spec.rs` at `rel` as approved.
///
/// # Errors
/// A copy that cannot be read or written, or a result that is not Rust.
pub fn approve(root: &Path, rel: &str, changes: &Changes) -> Result<(), String> {
    let copy = copy_of(root, rel);
    match changes.get("") {
        Some(Some(whole)) => write(&copy, whole),
        Some(None) => fs::remove_file(&copy).map_err(|e| format!("{}: {e}", copy.display())),
        None => {
            let approved = py::read_text_strict(&copy).map_err(|e| format!("{}: {e}", copy.display()))?;
            write(&copy, &compare::approve(&approved, changes)?)
        }
    }
}

/// New properties join what is approved, once the checks are green: weakening one asks from then
/// on. Nothing happens in a draft, before the first approval, or while anything needs approval.
///
/// # Errors
/// A spec that cannot be compared, or a copy that cannot be written.
pub fn lock_new(root: &Path) -> Result<(), String> {
    if is_draft(root)? || !exists(root) {
        return Ok(());
    }
    let mut joined = Vec::new();
    let status = Status::of(root)?;
    if !status.findings.is_empty() {
        return Ok(());
    }
    for (rel, fresh) in status.fresh {
        let now = py::read_text(&root.join(&rel).to_string_lossy());
        write(&copy_of(root, &rel), &now)?;
        joined.extend(fresh.iter().map(|label| format!("- {rel}: {label}")));
    }
    if joined.is_empty() {
        return Ok(());
    }
    let path = root.join(UNREVIEWED);
    let before = if path.is_file() {
        py::read_text(&path.to_string_lossy())
    } else {
        UNREVIEWED_HEAD.into()
    };
    write(&path, &format!("{before}{}\n", joined.join("\n")))
}

/// Everything in the project's specs is approved as it is, and the project is no draft (any
/// more). Returns the approved files.
///
/// # Errors
/// A spec that does not parse (nothing is changed then), or a file that cannot be written.
pub fn promote(root: &Path) -> Result<Vec<String>, String> {
    let specs = specs_in(root);
    if specs.is_empty() {
        return Err("the project has no spec.rs".into());
    }
    let mut texts = Vec::new();
    for rel in &specs {
        let text = py::read_text(&root.join(rel).to_string_lossy());
        compare::labels(&text).map_err(|e| format!("{rel} does not parse ({e})"))?;
        texts.push(text);
    }
    for (rel, text) in specs.iter().zip(&texts) {
        write(&copy_of(root, rel), text)?;
    }
    for rel in specs_in(&root.join(APPROVED)) {
        if !specs.contains(&rel) {
            let copy = copy_of(root, &rel);
            fs::remove_file(&copy).map_err(|e| format!("{}: {e}", copy.display()))?;
        }
    }
    let unreviewed = root.join(UNREVIEWED);
    if unreviewed.is_file() {
        fs::remove_file(&unreviewed).map_err(|e| format!("{}: {e}", unreviewed.display()))?;
    }
    if is_draft(root)? {
        set_draft(root, false)?;
    }
    Ok(specs)
}

/// Makes the project a draft.
///
/// # Errors
/// A zdack.toml that cannot be read or written.
pub fn start_draft(root: &Path) -> Result<(), String> {
    set_draft(root, true)
}

// ───────────────────────────── zdack spec check ─────────────────────────────

/// Every `spec.rs` of the project against its approved copy.
struct Status {
    findings: Vec<(String, Vec<Finding>)>,
    fresh: Vec<(String, Vec<String>)>,
}

impl Status {
    fn of(root: &Path) -> Result<Self, String> {
        let draft = is_draft(root)?;
        let now = specs_in(root);
        let mut all = now.clone();
        all.extend(specs_in(&root.join(APPROVED)));
        all.sort();
        all.dedup();
        let mut this = Self {
            findings: Vec::new(),
            fresh: Vec::new(),
        };
        for rel in all {
            let text = now
                .contains(&rel)
                .then(|| py::read_text(&root.join(&rel).to_string_lossy()));
            let report = judge(root, &rel, text.as_deref(), draft)?;
            if !report.findings.is_empty() {
                this.findings.push((rel.clone(), report.findings));
            }
            if !report.fresh.is_empty() {
                this.fresh.push((rel, report.fresh));
            }
        }
        Ok(this)
    }
}

/// `zdack spec check`: the comparison the hooks make, for `scripts/verify.sh`. Returns what to
/// print and whether the spec stands.
pub fn check(root: &Path) -> (String, bool) {
    let result = is_draft(root).and_then(|draft| {
        if !draft && !exists(root) {
            return Err(format!(
                "nothing is approved yet ({APPROVED} is empty). Ask the user to review the spec and to send the message `zdack promote`: \
                 it records every spec.rs as approved"
            ));
        }
        Ok((draft, Status::of(root)?))
    });
    let (draft, status) = match result {
        Ok(found) => found,
        Err(e) => return (format!("✗ {e}"), false),
    };
    let mut out = Vec::new();
    for (rel, findings) in &status.findings {
        out.push(format!("✗ {rel} is not what the user approved:"));
        out.extend(findings.iter().map(|f| format!("    {f}")));
    }
    if !status.findings.is_empty() {
        out.push(
            "  Restore these, or make the change with the edit tool: the zdack hook says how to ask the user.".into(),
        );
    }
    if draft {
        let assumed = py::read_text(&root.join(ASSUMPTIONS).to_string_lossy());
        out.push(format!("  DRAFT – {LABEL}. Not approved yet:"));
        for (rel, fresh) in &status.fresh {
            for label in fresh {
                // `P3 – sentence (fn name)`: named in the file by its identifier or its name.
                let id = label.split_once(" – ").map(|(id, _)| id);
                let name = label.trim_end_matches(')').rsplit([' ', '(']).next().unwrap_or(label);
                let named = |w: &str| regex(&format!(r"(^|\W){}(\W|\z)", regex::escape(w))).is_match(&assumed);
                let noted = id.is_none_or(named) || named(name);
                out.push(format!(
                    "    {rel}: {label}{}",
                    if noted { "" } else { "  [not in assumptions.md]" }
                ));
            }
        }
    } else {
        let new: usize = status.fresh.iter().map(|(_, fresh)| fresh.len()).sum();
        if new > 0 {
            out.push(format!(
                "  {new} new item(s) nobody has to approve; they join the approved spec when the checks are green"
            ));
        }
        if status.findings.is_empty() {
            out.push("  ✓ every approved item is unchanged".into());
        }
    }
    (out.join("\n"), status.findings.is_empty())
}
