//! The Python semantics the hook engine depends on, so that `zdack hook` decides exactly as
//! `hooks/zdack_hooks.py` does: truthiness, `str()` and `repr()`, `json.dumps`, `str.strip` and
//! `str.splitlines`, text files read with universal newlines, and pathlib's paths.

use serde_json::{Map, Value};
use std::fmt::Write as _;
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

/// A JSON number literal Python reads as a float (it has a fraction or an exponent).
fn is_float_literal(n: &serde_json::Number) -> bool {
    n.as_str().contains(['.', 'e', 'E'])
}

/// The float Python's json makes of a number literal (`1e400` is infinity).
pub fn number_f64(n: &serde_json::Number) -> f64 {
    n.as_str().parse().unwrap_or(f64::NAN)
}

/// Python's `bool(value)`.
pub fn truthy(v: &Value) -> bool {
    match v {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) if is_float_literal(n) => number_f64(n) != 0.0,
        Value::Number(n) => n.as_str().trim_start_matches('-').bytes().any(|b| b != b'0'),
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

/// Python's `str(value)`.
pub fn to_str(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        other => repr(other),
    }
}

/// Python's `repr(value)` of what `json.loads` returns.
pub fn repr(v: &Value) -> String {
    match v {
        Value::Null => "None".into(),
        Value::Bool(true) => "True".into(),
        Value::Bool(false) => "False".into(),
        Value::Number(n) if is_float_literal(n) => float_repr(number_f64(n)),
        Value::Number(n) => int_repr(n.as_str()),
        Value::String(s) => str_repr(s),
        Value::Array(a) => format!("[{}]", a.iter().map(repr).collect::<Vec<_>>().join(", ")),
        Value::Object(o) => {
            let items: Vec<String> = o.iter().map(|(k, v)| format!("{}: {}", str_repr(k), repr(v))).collect();
            format!("{{{}}}", items.join(", "))
        }
    }
}

fn int_repr(literal: &str) -> String {
    if literal.trim_start_matches('-').bytes().all(|b| b == b'0') {
        "0".into()
    } else {
        literal.into()
    }
}

/// `repr(float)`: the shortest digits that read back, scientific below 1e-4 and from 1e16.
pub fn float_repr(x: f64) -> String {
    if x.is_nan() {
        return "nan".into();
    }
    if x.is_infinite() {
        return if x > 0.0 { "inf" } else { "-inf" }.into();
    }
    let sci = format!("{x:e}"); // e.g. "-1.2345e3": shortest round-trip digits
    let (mantissa, exponent) = sci.split_once('e').unwrap_or((&sci, "0"));
    let exponent: i64 = exponent.parse().unwrap_or(0);
    let negative = mantissa.starts_with('-');
    let digits: String = mantissa.chars().filter(char::is_ascii_digit).collect();
    let sign = if negative { "-" } else { "" };
    if (-4..16).contains(&exponent) {
        let point = exponent + 1; // digits before the decimal point
        let len = i64::try_from(digits.len()).unwrap_or(i64::MAX);
        let zeros = |n: i64| "0".repeat(usize::try_from(n).unwrap_or(0));
        if point <= 0 {
            format!("{sign}0.{}{digits}", zeros(-point))
        } else if point >= len {
            format!("{sign}{digits}{}.0", zeros(point - len))
        } else {
            let (int, frac) = digits.split_at(usize::try_from(point).unwrap_or(0));
            format!("{sign}{int}.{frac}")
        }
    } else {
        let mut chars = digits.chars();
        let lead: String = chars.next().into_iter().collect();
        let rest: String = chars.collect();
        let rest = if rest.is_empty() {
            String::new()
        } else {
            format!(".{rest}")
        };
        let exp_sign = if exponent < 0 { '-' } else { '+' };
        format!("{sign}{lead}{rest}e{exp_sign}{:02}", exponent.unsigned_abs())
    }
}

/// Whether `repr()` shows the character as is. Python asks the Unicode database; this covers the
/// control, format, separator and private-use characters a payload can plausibly contain.
fn printable(c: char) -> bool {
    let n = u32::from(c);
    !(n < 0x20
        || (0x7f..=0xa0).contains(&n)
        || n == 0xad
        || n == 0x1680
        || (0x2000..=0x200f).contains(&n)
        || (0x2028..=0x202f).contains(&n)
        || (0x205f..=0x206f).contains(&n)
        || n == 0x3000
        || (0xd800..=0xf8ff).contains(&n)
        || (0xfdd0..=0xfdef).contains(&n)
        || n == 0xfeff
        || (0xfff9..=0xfffb).contains(&n)
        || n & 0xfffe == 0xfffe
        || n >= 0xf0000)
}

/// `repr(str)`.
pub fn str_repr(s: &str) -> String {
    let quote = if s.contains('\'') && !s.contains('"') {
        '"'
    } else {
        '\''
    };
    let mut out = String::with_capacity(s.len() + 2);
    out.push(quote);
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '\t' => out.push_str("\\t"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            c if c == quote => {
                out.push('\\');
                out.push(c);
            }
            c if printable(c) => out.push(c),
            c if u32::from(c) <= 0xff => _ = write!(out, "\\x{:02x}", u32::from(c)),
            c if u32::from(c) <= 0xffff => _ = write!(out, "\\u{:04x}", u32::from(c)),
            c => _ = write!(out, "\\U{:08x}", u32::from(c)),
        }
    }
    out.push(quote);
    out
}

/// `json.dumps(str)`: ASCII only, as Python writes it.
pub fn quote(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\x08' => out.push_str("\\b"),
            '\x0c' => out.push_str("\\f"),
            ' '..='~' => out.push(c),
            c => {
                let mut units = [0u16; 2];
                for unit in c.encode_utf16(&mut units) {
                    _ = write!(out, "\\u{unit:04x}");
                }
            }
        }
    }
    out.push('"');
    out
}

/// `json.dumps(value)` with Python's separators. Objects come out in key order.
pub fn dumps(v: &Value) -> String {
    match v {
        Value::Null => "null".into(),
        Value::Bool(b) => b.to_string(),
        Value::Number(n) if is_float_literal(n) => {
            let x = number_f64(n);
            if x.is_nan() {
                "NaN".into()
            } else if x.is_infinite() {
                if x > 0.0 { "Infinity" } else { "-Infinity" }.into()
            } else {
                float_repr(x)
            }
        }
        Value::Number(n) => int_repr(n.as_str()),
        Value::String(s) => quote(s),
        Value::Array(a) => format!("[{}]", a.iter().map(dumps).collect::<Vec<_>>().join(", ")),
        Value::Object(o) => object(o.iter().map(|(k, v)| (k.as_str(), dumps(v)))),
    }
}

/// A JSON object from already encoded values, in the order given (Python's dicts keep it).
pub fn object<'a>(pairs: impl IntoIterator<Item = (&'a str, String)>) -> String {
    let items: Vec<String> = pairs.into_iter().map(|(k, v)| format!("{}: {v}", quote(k))).collect();
    format!("{{{}}}", items.join(", "))
}

/// The message of Python's `OSError` for a file: `[Errno 2] No such file or directory: 'x'`.
pub fn os_error(e: &io::Error, filename: &str) -> String {
    match e.raw_os_error() {
        Some(code) => {
            let text = e.to_string();
            let reason = text.strip_suffix(&format!(" (os error {code})")).unwrap_or(&text);
            format!("[Errno {code}] {reason}: {}", str_repr(filename))
        }
        None => format!("{e}: {}", str_repr(filename)),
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

/// `Path(path).expanduser()` for `~` and `~/…`. Another user's `~name` stays as written.
fn expanduser(path: String) -> String {
    let mut parts = path.splitn(2, '/');
    if parts.next() == Some("~")
        && let Some(home) = home()
    {
        return normpath(&format!("{home}/{}", parts.next().unwrap_or_default()));
    }
    path
}

/// The engine's `resolve(cwd, path)`: `~` expanded, relative paths joined to `cwd`, no I/O.
pub fn join_path(cwd: &str, path: &str) -> String {
    let p = expanduser(normpath(path));
    if p.starts_with('/') {
        p
    } else {
        normpath(&format!("{}/{p}", normpath(cwd)))
    }
}

/// How many symbolic links one path may pass through, as the kernel's ELOOP limit.
const MAX_LINKS: u32 = 40;

/// `Path(path).resolve()`: absolute, every symbolic link that exists followed, `..` applied after.
/// A path that does not exist (yet) resolves as far as it does and keeps the rest as written.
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
        match fs::read_link(&next) {
            Ok(target) => {
                links += 1;
                if links > MAX_LINKS {
                    return Err(io::Error::other(format!(
                        "Symlink loop from {}",
                        str_repr(&next.to_string_lossy())
                    )));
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
    fn float_repr_like_python() {
        let cases = [
            (0.0, "0.0"),
            (-0.0, "-0.0"),
            (1.0, "1.0"),
            (1.5, "1.5"),
            (0.0001, "0.0001"),
            (0.00001, "1e-05"),
            (1e16, "1e+16"),
            (1_234_567_890_123_456.0, "1234567890123456.0"),
            (1_766_160_000.123_456, "1766160000.123456"),
            (1.5e300, "1.5e+300"),
        ];
        for (x, want) in cases {
            assert_eq!(float_repr(x), want, "{x}");
        }
    }

    #[test]
    fn dumps_like_python() {
        let v: Value = serde_json::from_str(r#"{"b": [1, 2.50, -0, 1e400, true, null], "a": "é\u0001\"🦀"}"#).unwrap();
        assert_eq!(
            dumps(&v),
            r#"{"a": "\u00e9\u0001\"\ud83e\udd80", "b": [1, 2.5, 0, Infinity, true, null]}"#
        );
    }

    #[test]
    fn str_and_repr_like_python() {
        let v: Value = serde_json::from_str(r#"["it's", "a\nb", 3, 0.5, null, false, {"k": "v"}]"#).unwrap();
        assert_eq!(to_str(&v), r#"["it's", 'a\nb', 3, 0.5, None, False, {'k': 'v'}]"#);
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
        assert_eq!(path_name("/a/b.rs"), "b.rs");
        assert_eq!(path_name("/"), "");
    }

    #[test]
    fn realpath_resolves_missing_parts_lexically() {
        let resolved = realpath("/no-such-dir-zdack/x/../y").unwrap();
        assert_eq!(resolved, PathBuf::from("/no-such-dir-zdack/y"));
    }

    #[test]
    fn os_error_like_python() {
        let e = io::Error::from_raw_os_error(2);
        assert_eq!(os_error(&e, "cargo"), "[Errno 2] No such file or directory: 'cargo'");
    }
}
