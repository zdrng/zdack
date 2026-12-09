//! Pattern: `Secret<T>` – sensitive values that cannot leak into logs.
//!
//! `Debug` prints `Secret([REDACTED])`, there is no `Display`, no `Clone` and no `Deref`.
//! Reading the value requires an explicit, grep-able call to [`Secret::expose`].
//!
//! Limits: the memory is not zeroed on drop (that needs the `zeroize` crate, which a
//! shell may use) and comparisons are not constant-time. Token comparison against an
//! attacker belongs in the shell, behind a constant-time compare.

use core::fmt;

/// A value that must never be printed or logged.
#[derive(PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Secret<T>(T);

impl<T> Secret<T> {
    /// Wraps a sensitive value.
    #[must_use]
    pub const fn new(value: T) -> Self {
        Self(value)
    }

    /// Explicit access. Every call site is a place where a secret is used.
    #[must_use]
    pub const fn expose(&self) -> &T {
        &self.0
    }
}

impl<T> fmt::Debug for Secret<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Secret([REDACTED])")
    }
}
