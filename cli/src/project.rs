//! A zdack project: its root (the nearest `zdack.toml` upwards), the `[zdack]` entries of that
//! file (`version`, `dev-shell`) and how its version compares with this binary's.

use crate::py::{self, SPACE};
use regex::Regex;
use std::cmp::Ordering;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

/// The zdack version this binary belongs to (the crate's version, the same as zdack.json's).
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
/// A project whose zdack.toml names no version predates recorded versions: the first published one.
pub const UNVERSIONED: &str = "0.2.0";

/// The compact rule set, the same file the plugin and the template's AGENTS.md are made from.
pub fn rules_text() -> String {
    py::strip(&py::universal_newlines(include_str!("../../rules.md"))).to_string()
}

/// The nearest directory from `start` upwards (symbolic links resolved) with a `zdack.toml`.
pub fn find_root(start: &str) -> io::Result<Option<PathBuf>> {
    if start.is_empty() {
        return Ok(None);
    }
    let path = py::realpath(start)?;
    Ok(path
        .ancestors()
        .find(|dir| dir.join("zdack.toml").is_file())
        .map(Path::to_path_buf))
}

/// A regular expression from a pattern this program defines (never from input).
#[expect(clippy::expect_used, reason = "constant patterns, each compiled by the tests")]
pub fn regex(pattern: &str) -> Regex {
    Regex::new(pattern).expect("a constant pattern compiles")
}

static TABLE_HEADER: LazyLock<Regex> =
    LazyLock::new(|| regex(&format!(r"^\[[{SPACE}]*([^\[\]]*?)[{SPACE}]*\]([{SPACE}]*#.*)?\z")));
static QUOTED: LazyLock<Regex> = LazyLock::new(|| {
    regex(&format!(
        r#"^(?:"([^"]*)"([{SPACE}]*#.*)?|'([^']*)'([{SPACE}]*#.*)?)\z"#
    ))
});
const TOML_STRING: &str = r#""(?:[^"\\\n]|\\.)*""#;
static STRING_ARRAY: LazyLock<Regex> = LazyLock::new(|| {
    let (s, ts) = (SPACE, TOML_STRING);
    regex(&format!(
        r"^\[[{s}]*((?:{ts}[{s}]*,[{s}]*)*(?:{ts})?)[{s}]*,?[{s}]*\]([{s}]*#.*)?\z"
    ))
});

/// The text of the project's zdack.toml.
fn toml_of(root: &Path) -> String {
    py::read_text(&root.join("zdack.toml").to_string_lossy())
}

/// The raw value of `key` in the `[zdack]` table of the text of a zdack.toml; None if absent.
pub fn zdack_entry(text: &str, key: &str) -> Option<String> {
    let entry = regex(&format!(r"^{}[{SPACE}]*=[{SPACE}]*(.*)\z", regex::escape(key)));
    let mut table = String::new();
    for line in py::splitlines(text) {
        let stripped = py::strip(line);
        if stripped.starts_with('[') {
            // A table header; `[[array]]` and others never name `zdack`.
            table = TABLE_HEADER
                .captures(stripped)
                .and_then(|c| c.get(1))
                .map_or(stripped, |m| m.as_str())
                .to_string();
            continue;
        }
        if table == "zdack"
            && let Some(value) = entry.captures(stripped).and_then(|c| c.get(1))
        {
            return Some(py::strip(value.as_str()).to_string());
        }
    }
    None
}

/// The `version` of the `[zdack]` table in the project's zdack.toml, as written; None if absent.
pub fn project_version(root: &Path) -> Option<String> {
    let value = zdack_entry(&toml_of(root), "version")?;
    let Some(quoted) = QUOTED.captures(&value) else {
        return Some(value);
    };
    quoted.get(1).or_else(|| quoted.get(3)).map(|m| m.as_str().to_string())
}

/// `dev-shell` in zdack.toml is not a one-line array of double-quoted strings.
#[derive(Debug, PartialEq, Eq)]
pub struct DevShellError(pub String);

impl std::fmt::Display for DevShellError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// The command prefix the checks run through (`[zdack] dev-shell`), e.g. `["nix", "develop", "-c"]`.
///
/// Empty when the project sets none: the checks run in the caller's own environment. A value that
/// is set but cannot be read is an error, never ignored: running the checks without the shell the
/// project asked for would report tools as missing, or check with the wrong ones.
pub fn dev_shell(root: &Path) -> Result<Vec<String>, DevShellError> {
    let Some(value) = zdack_entry(&toml_of(root), "dev-shell") else {
        return Ok(Vec::new());
    };
    let Some(items) = STRING_ARRAY.captures(&value).and_then(|c| c.get(1)) else {
        return Err(DevShellError(format!(
            "`dev-shell = {value}` in zdack.toml is not a one-line array of double-quoted strings"
        )));
    };
    let list = format!("[{}]", py::rstrip(items.as_str()).trim_end_matches(','));
    let words: Vec<serde_json::Value> = serde_json::from_str(&list)
        .map_err(|e| DevShellError(format!("`dev-shell = {value}` in zdack.toml cannot be read: {e}")))?;
    let words: Option<Vec<String>> = words
        .iter()
        .map(|w| w.as_str().filter(|w| !w.is_empty()).map(str::to_string))
        .collect();
    match words {
        Some(words) if !words.is_empty() => Ok(words),
        _ => Err(DevShellError(format!(
            "`dev-shell = {value}` in zdack.toml must name a command (non-empty strings)"
        ))),
    }
}

/// A version `X.Y.Z`, compared numerically (any number of digits, as Python's int).
#[derive(Debug, PartialEq, Eq)]
pub struct Version([String; 3]);

impl Version {
    /// `0.3.0` → Some; anything else → None.
    pub fn parse(text: &str) -> Option<Self> {
        let mut parts = py::strip(text).split('.');
        let mut next = || {
            parts
                .next()
                .filter(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))
                .map(|p| p.trim_start_matches('0').to_string())
        };
        let version = Self([next()?, next()?, next()?]);
        parts.next().is_none().then_some(version)
    }
}

impl Ord for Version {
    fn cmp(&self, other: &Self) -> Ordering {
        self.0
            .iter()
            .zip(&other.0)
            .map(|(a, b)| a.len().cmp(&b.len()).then_with(|| a.cmp(b)))
            .find(|o| o.is_ne())
            .unwrap_or(Ordering::Equal)
    }
}

impl PartialOrd for Version {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// How the user starts a zdack skill in this agent.
pub fn command_name(harness: &str, skill: &str) -> String {
    match harness {
        "opencode" => format!("/zdack-{skill}"),
        "codex" => format!("the `{skill}` skill of the zdack plugin"),
        _ => format!("/zdack:{skill}"),
    }
}

/// One line when the project's zdack version differs from this one, else None.
pub fn version_hint(harness: &str, root: &Path) -> Option<String> {
    let written = project_version(root);
    let shown = written.as_deref().unwrap_or(UNVERSIONED);
    let installed = Version::parse(VERSION)?;
    let upgrade = command_name(harness, "upgrade");
    let Some(project) = Version::parse(shown) else {
        return Some(format!(
            "zdack {VERSION} is installed, but the version in this project's zdack.toml ({}) \
             is not a version (`[zdack] version = \"X.Y.Z\"`): tell the user; {upgrade} asks which one it is.",
            serde_json::Value::from(shown)
        ));
    };
    match project.cmp(&installed) {
        Ordering::Less => Some(format!(
            "zdack {VERSION} is installed, this project is at {shown}: run {upgrade}. \
             Tell the user; migrate only when they ask."
        )),
        Ordering::Greater => Some(format!(
            "This project is at zdack {shown}, but only zdack {VERSION} is installed: tell the user to update \
             the zdack plugin. Its rules, patterns and migration notes may be older than this project."
        )),
        Ordering::Equal => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::sync::atomic::{AtomicU32, Ordering as AtomicOrdering};

    /// A fresh directory under the system's temporary directory, removed by `Drop`.
    pub struct TempDir(pub PathBuf);

    impl TempDir {
        pub fn new() -> Self {
            static COUNT: AtomicU32 = AtomicU32::new(0);
            let n = COUNT.fetch_add(1, AtomicOrdering::Relaxed);
            let dir = std::env::temp_dir().join(format!("zdack-cli-test-{}-{n}", std::process::id()));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).unwrap();
            Self(fs::canonicalize(&dir).unwrap())
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn project(toml: &str) -> TempDir {
        let dir = TempDir::new();
        fs::write(dir.0.join("zdack.toml"), toml).unwrap();
        dir
    }

    #[test]
    fn the_crate_carries_the_version_of_zdack_json() {
        let meta: serde_json::Value = serde_json::from_str(include_str!("../../zdack.json")).unwrap();
        assert_eq!(meta["version"], VERSION);
    }

    #[test]
    fn root_is_the_nearest_zdack_toml_upwards() {
        let outer = project("");
        let inner = outer.0.join("a/b");
        fs::create_dir_all(&inner).unwrap();
        let s = |p: &Path| p.to_string_lossy().into_owned();
        assert_eq!(find_root(&s(&inner)).unwrap(), Some(outer.0.clone()));
        assert_eq!(
            find_root(&s(&inner.join("not/yet/created"))).unwrap(),
            Some(outer.0.clone())
        );
        fs::write(outer.0.join("a/zdack.toml"), "").unwrap();
        assert_eq!(find_root(&s(&inner)).unwrap(), Some(outer.0.join("a")));
        fs::create_dir(outer.0.join("a/b/zdack.toml")).unwrap(); // a directory does not count
        assert_eq!(find_root(&s(&inner)).unwrap(), Some(outer.0.join("a")));
        assert_eq!(find_root("").unwrap(), None);
    }

    #[test]
    fn root_search_follows_symbolic_links() {
        let real = project("");
        let elsewhere = TempDir::new();
        let link = elsewhere.0.join("link");
        std::os::unix::fs::symlink(&real.0, &link).unwrap();
        assert_eq!(
            find_root(&link.join("src").to_string_lossy()).unwrap(),
            Some(real.0.clone())
        );
        assert_eq!(find_root(&elsewhere.0.to_string_lossy()).unwrap(), None);
    }

    #[test]
    fn version_as_written() {
        let cases = [
            ("[zdack]\nversion = \"0.3.0\"", Some("0.3.0")),
            (
                "# c\n[zdack]  # aligned\nversion = \"0.3.0\"  # set by /zdack:new",
                Some("0.3.0"),
            ),
            ("[ zdack ]\nversion='9.0.0' # single", Some("9.0.0")),
            ("[zdack]\nversion = 3", Some("3")),
            ("[zdack]\nversion = \"", Some("\"")),
            ("", None),
            ("[zdack]", None),
            ("[core.extra]\nversion = \"9.0.0\"", None),
            ("[[zdack]]\nversion = \"9.0.0\"", None),
            ("[zdack]\n[core]\nversion = \"9.0.0\"", None),
        ];
        for (toml, want) in cases {
            assert_eq!(project_version(&project(toml).0).as_deref(), want, "{toml}");
        }
    }

    #[test]
    fn versions_compare_numerically() {
        let v = |s| Version::parse(s).unwrap();
        assert!(v("0.13.0") > v("0.3.0"));
        assert!(v("1.0.0") > v("0.99.99"));
        assert!(v("100000000000000000000.0.0") > v("99999999999999999999.0.0"));
        assert_eq!(v("0.03.0"), v("0.3.0"));
        for bad in ["1.2", "x.y.z", "1.2.3.4", "", "1..2", "-1.0.0"] {
            assert_eq!(Version::parse(bad), None, "{bad}");
        }
    }

    #[test]
    fn dev_shell_values() {
        let shell = |value: &str| dev_shell(&project(&format!("[zdack]\ndev-shell = {value}\n")).0);
        assert_eq!(shell(r#"["nix", "develop", "-c"]"#).unwrap(), ["nix", "develop", "-c"]);
        assert_eq!(
            shell(r#"[ "devbox","run", "--", ]  # comment"#).unwrap(),
            ["devbox", "run", "--"]
        );
        assert_eq!(shell(r#"["a\"b"]"#).unwrap(), ["a\"b"]);
        assert_eq!(dev_shell(&project("[zdack]\n").0).unwrap(), Vec::<String>::new());
        assert!(
            shell(r#""nix develop""#)
                .unwrap_err()
                .0
                .contains("is not a one-line array")
        );
        assert!(shell("['nix']").unwrap_err().0.contains("is not a one-line array"));
        assert!(shell("[\"nix\",").unwrap_err().0.contains("is not a one-line array"));
        assert!(shell(r#"["a\x"]"#).unwrap_err().0.contains("cannot be read"));
        assert!(shell("[]").unwrap_err().0.contains("must name a command"));
        assert!(shell(r#"["nix", ""]"#).unwrap_err().0.contains("must name a command"));
    }

    #[test]
    fn hint_for_each_version() {
        let hint = |toml: &str, harness| version_hint(harness, &project(toml).0);
        assert_eq!(hint(&format!("[zdack]\nversion = \"{VERSION}\""), "claude"), None);
        assert!(
            hint("[zdack]\nversion = \"0.0.1\"", "opencode")
                .unwrap()
                .contains("at 0.0.1: run /zdack-upgrade")
        );
        assert!(
            hint("", "claude")
                .unwrap()
                .contains("this project is at 0.2.0: run /zdack:upgrade")
        );
        assert!(
            hint("[zdack]\nversion = \"999.0.0\"", "codex")
                .unwrap()
                .starts_with("This project is at zdack 999.0.0")
        );
        assert!(
            hint("[zdack]\nversion = \"1.2\"", "claude")
                .unwrap()
                .contains("(\"1.2\") is not a version")
        );
    }
}
