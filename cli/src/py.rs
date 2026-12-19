//! The Python semantics the hook engine's decisions rest on (it began as a Python script):
//! truthiness, `str.strip` and `str.splitlines`, text files read with universal newlines, and
//! pathlib's paths. Its answers are plain JSON (`serde_json`).

use serde_json::{Map, Value};
use std::fs;
use std::io;
use std::path::{Component, Path, PathBuf};

/// `str.isspace()`: Unicode whitespace plus the four ASCII separators U+001C..U+001F.
pub fn is_space(c: char) -> bool {
    c.is_whitespace() || ('\x1c'..='\x1f').contains(&c)
}

/// `\s` of Python's `re` for str patterns (the same set as `str.isspace()`), for regex classes.
pub const SPACE: &str = r"\s\x1C-\x1F";

pub fn strip(s: &str) -> &str {
    s.trim_matches(is_space)
}

pub fn rstrip(s: &str) -> &str {
    s.trim_end_matches(is_space)
}

/// `str.splitlines()`: every line boundary Python knows, no trailing empty line.
pub fn splitlines(s: &str) -> Vec<&str> {
    let mut lines = Vec::new();
    let mut start = 0;
    let mut chars = s.char_indices().peekable();
    while let Some((i, c)) = chars.next() {
        if matches!(
            c,
            '\n' | '\r' | '\x0b' | '\x0c' | '\x1c' | '\x1d' | '\x1e' | '\u{85}' | '\u{2028}' | '\u{2029}'
        ) {
            lines.push(s.get(start..i).unwrap_or_default());
            start = i + c.len_utf8();
            if c == '\r' && chars.peek().is_some_and(|&(_, next)| next == '\n') {
                chars.next();
                start += 1;
            }
        }
    }
    if start < s.len() {
        lines.push(s.get(start..).unwrap_or_default());
    }
    lines
}

/// Text mode's universal newlines: `\r\n` and `\r` read as `\n`.
pub fn universal_newlines(s: &str) -> String {
    s.replace("\r\n", "\n").replace('\r', "\n")
}

/// `Path(path).read_text(encoding="utf-8")`, or the error.
pub fn read_text_strict(path: &Path) -> io::Result<String> {
    let bytes = fs::read(path)?;
    let text = String::from_utf8(bytes).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    Ok(universal_newlines(&text))
}

/// The engine's `read_text`: the file's text, or "" when it cannot be read.
pub fn read_text(path: &str) -> String {
    read_text_strict(Path::new(path)).unwrap_or_default()
}

// ───────────────────────────── values ─────────────────────────────

/// Python's `bool(value)`.
pub fn truthy(v: &Value) -> bool {
    match v {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().is_some_and(|x| x != 0.0),
        Value::String(s) => !s.is_empty(),
        Value::Array(a) => !a.is_empty(),
        Value::Object(o) => !o.is_empty(),
    }
}

/// `a.get(k1) or a.get(k2) or ...`: the first truthy value.
pub fn get_truthy<'a>(map: &'a Map<String, Value>, keys: &[&str]) -> Option<&'a Value> {
    keys.iter().filter_map(|k| map.get(*k)).find(|v| truthy(v))
}

/// The engine's `first(ti, *keys)`: the first key that is present and not None.
pub fn first<'a>(map: &'a Map<String, Value>, keys: &[&str]) -> Option<&'a Value> {
    keys.iter().filter_map(|k| map.get(*k)).find(|v| !v.is_null())
}

/// A value as text: a string as it is, anything else as JSON.
pub fn to_str(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

// ───────────────────────────── paths ─────────────────────────────

/// `str(PurePosixPath(s))`: no empty or `.` parts, no trailing slash, "" is ".".
pub fn normpath(s: &str) -> String {
    let root = if s.starts_with("//") && !s.starts_with("///") {
        "//"
    } else if s.starts_with('/') {
        "/"
    } else {
        ""
    };
    let parts: Vec<&str> = s.split('/').filter(|p| !p.is_empty() && *p != ".").collect();
    if root.is_empty() && parts.is_empty() {
        ".".into()
    } else {
        format!("{root}{}", parts.join("/"))
    }
}

/// `Path(s).name`.
pub fn path_name(s: &str) -> &str {
    s.rsplit('/').next().filter(|n| *n != ".").unwrap_or_default()
}

/// The home directory as `Path.home()` finds it: `$HOME`, else the system's record.
pub fn home() -> Option<String> {
    match std::env::var_os("HOME") {
        Some(h) => Some(h.to_string_lossy().into_owned()),
        None => std::env::home_dir().map(|h| h.to_string_lossy().into_owned()),
    }
}

/// `~` and `~/…` in the home directory (as `Path.expanduser()`); None for any other path,
/// another user's `~name` included.
pub fn expand_home(path: &str) -> Option<String> {
    let path = normpath(path);
    let mut parts = path.splitn(2, '/');
    if parts.next() != Some("~") {
        return None;
    }
    Some(normpath(&format!("{}/{}", home()?, parts.next().unwrap_or_default())))
}

/// `path` as written (a leading `~` too), relative to `cwd`, without I/O.
pub fn join_path(cwd: &str, path: &str) -> String {
    let p = normpath(path);
    if p.starts_with('/') {
        p
    } else {
        normpath(&format!("{}/{p}", normpath(cwd)))
    }
}

/// How many symbolic links one path may pass through, as the kernel's ELOOP limit.
const MAX_LINKS: u32 = 40;

/// `Path(path).resolve()`: absolute, every symbolic link that exists followed, `..` applied after.
/// A path that does not exist (yet) resolves as far as it does and keeps the rest as written; so
/// does a symbolic link loop (as Python's non-strict resolve), never an error.
pub fn realpath(path: &str) -> io::Result<PathBuf> {
    let start = if path.starts_with('/') {
        PathBuf::from(path)
    } else {
        std::env::current_dir()?.join(path)
    };
    let mut todo: Vec<std::ffi::OsString> = Vec::new();
    push_parts(&mut todo, &start);
    let mut out = PathBuf::from("/");
    let mut links = 0;
    while let Some(part) = todo.pop() {
        if part == ".." {
            out.pop();
            continue;
        }
        let next = out.join(&part);
        if links > MAX_LINKS {
            out = next; // a loop: the rest applies as written
            continue;
        }
        match fs::read_link(&next) {
            Ok(target) => {
                links += 1;
                if links > MAX_LINKS {
                    out = next;
                    continue;
                }
                if target.is_absolute() {
                    out = PathBuf::from("/");
                }
                push_parts(&mut todo, &target);
            }
            Err(_) => out = next,
        }
    }
    Ok(out)
}

/// Push the parts of `path` so that they pop in order (a stack).
fn push_parts(todo: &mut Vec<std::ffi::OsString>, path: &Path) {
    let parts: Vec<std::ffi::OsString> = path
        .components()
        .filter_map(|c| match c {
            Component::Normal(s) => Some(s.to_os_string()),
            Component::ParentDir => Some("..".into()),
            Component::RootDir | Component::CurDir | Component::Prefix(_) => None,
        })
        .collect();
    todo.extend(parts.into_iter().rev());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splitlines_like_python() {
        assert_eq!(splitlines(""), Vec::<&str>::new());
        assert_eq!(splitlines("a\n"), vec!["a"]);
        assert_eq!(splitlines("a\r\nb\rc\x1cd\n\ne"), vec!["a", "b", "c", "d", "", "e"]);
    }

    #[test]
    fn values_as_text() {
        let v: Value = serde_json::from_str(r#"{"z": "rm", "a": ["spec.rs", 3]}"#).unwrap();
        assert_eq!(to_str(&v), r#"{"z":"rm","a":["spec.rs",3]}"#); // in the order sent
        assert_eq!(to_str(&Value::String("x".into())), "x");
    }

    #[test]
    fn truthiness_like_python() {
        for (json, want) in [
            ("0", false),
            ("-0", false),
            ("0.0", false),
            ("1e-400", false),
            ("2", true),
            ("\"\"", false),
            ("[]", false),
            ("{}", false),
            ("\"0\"", true),
        ] {
            assert_eq!(truthy(&serde_json::from_str(json).unwrap()), want, "{json}");
        }
    }

    #[test]
    fn paths_like_pathlib() {
        assert_eq!(normpath(""), ".");
        assert_eq!(normpath("./a//b/./c/"), "a/b/c");
        assert_eq!(normpath("/a/../b"), "/a/../b");
        assert_eq!(join_path("/p", "src/x.rs"), "/p/src/x.rs");
        assert_eq!(join_path("", "src/x.rs"), "src/x.rs");
        assert_eq!(join_path("/p", "/abs"), "/abs");
        assert_eq!(join_path("/p", "~/x"), "/p/~/x");
        assert_eq!(expand_home("~x/y"), None);
        assert_eq!(expand_home("a/~/y"), None);
        let home = normpath(&home().unwrap());
        assert_eq!(expand_home("~/y"), Some(format!("{home}/y")));
        assert_eq!(expand_home("~"), Some(home));
        assert_eq!(path_name("/a/b.rs"), "b.rs");
        assert_eq!(path_name("/"), "");
    }

    #[test]
    fn realpath_resolves_missing_parts_lexically() {
        let resolved = realpath("/no-such-dir-zdack/x/../y").unwrap();
        assert_eq!(resolved, PathBuf::from("/no-such-dir-zdack/y"));
    }

    #[test]
    fn realpath_keeps_a_link_loop_as_written() {
        let dir = std::env::temp_dir().join(format!("zdack-py-loop-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let dir = fs::canonicalize(&dir).unwrap();
        std::os::unix::fs::symlink("loop", dir.join("loop")).unwrap();
        let resolved = realpath(&format!("{}/loop/../src/spec.rs", dir.display())).unwrap();
        fs::remove_dir_all(&dir).unwrap();
        assert_eq!(resolved, dir.join("src/spec.rs"));
    }
}
