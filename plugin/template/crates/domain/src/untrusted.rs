//! Pattern: `Untrusted<T>` – raw input is quarantined until it is parsed.
//!
//! Everything that enters from outside (HTTP bodies, UI fields, files, FFI) is wrapped
//! in `Untrusted` by the shell. `Untrusted` has no getter, no `Deref` and a redacted
//! `Debug`. The only way out is [`Untrusted::parse`], which produces a domain type that
//! implements [`FromUntrusted`]. Raw input therefore can never flow into the core by accident.

use core::fmt;

/// Raw, unvalidated input from outside the system.
#[derive(Clone, PartialEq, Eq)]
pub struct Untrusted<T>(T);

/// A domain type that can be parsed from untrusted input.
///
/// Implementing this trait is the only way to read an [`Untrusted`] value.
/// Every implementation is therefore a parser that a reviewer should look at.
pub trait FromUntrusted<T>: Sized {
    /// Why the input was rejected.
    type Error;

    /// Validates and converts the raw value.
    ///
    /// # Errors
    /// Whatever the domain type rejects.
    fn from_untrusted(raw: T) -> Result<Self, Self::Error>;
}

impl<T> Untrusted<T> {
    /// Quarantines a raw value. Called by shells at the system boundary.
    #[must_use]
    pub const fn new(raw: T) -> Self {
        Self(raw)
    }

    /// The only way out: parse into a domain type.
    ///
    /// # Errors
    /// The domain type's parse error.
    pub fn parse<U: FromUntrusted<T>>(self) -> Result<U, U::Error> {
        U::from_untrusted(self.0)
    }
}

impl<T> fmt::Debug for Untrusted<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Untrusted(..)")
    }
}
