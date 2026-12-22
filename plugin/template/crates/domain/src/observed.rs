//! Pattern: `Observed<T>` and `Requested<T>` – what another program said, and what we asked of it.
//!
//! A program outside may rename, drop, delay or refuse what we ask. So "we asked for it" and "it
//! is so" are different types. The only way to an [`Observed`] is a message from the program,
//! parsed like all outside input ([`Observed::from_message`]). There is no conversion from a
//! [`Requested`]: state shown as fact takes an `Observed`, and an assumption that a request was
//! carried out does not compile.
//!
//! The limit: the types cannot tell where the shell got a raw message. A shell that wraps its own
//! text in `Untrusted` and calls it a message is a broken shell.

use crate::{FromUntrusted, Untrusted};

/// Something the program outside reported. True when it was said; it can be out of date.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Observed<T>(T);

/// Something we asked the program outside for. It says nothing about what the program did.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Requested<T>(T);

impl<T> Observed<T> {
    /// Parses a message the program sent: the only constructor.
    ///
    /// # Errors
    /// The parse error of `T`.
    pub fn from_message<M>(message: Untrusted<M>) -> Result<Self, T::Error>
    where
        T: FromUntrusted<M>,
    {
        message.parse().map(Self)
    }

    /// What was reported.
    #[must_use]
    pub const fn get(&self) -> &T {
        &self.0
    }
}

impl<T> Requested<T> {
    /// Records a request.
    #[must_use]
    pub const fn new(wanted: T) -> Self {
        Self(wanted)
    }

    /// What was asked for.
    #[must_use]
    pub const fn get(&self) -> &T {
        &self.0
    }
}

/// An `E…` property: something we take for granted about a program outside, because our own
/// guarantees need it and no check of ours can show it. It is never proven, only tested against
/// one version of the real program (`scripts/verify.sh --full` fails without that test).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Assumed {
    /// Identifier and name: `E1 rules_are_applied`.
    pub name: &'static str,
    /// The assumption in plain words.
    pub says: &'static str,
    /// The program.
    pub program: &'static str,
    /// The version it was tested against.
    pub version: &'static str,
    /// The test against the real program that is its evidence.
    pub test: &'static str,
}
