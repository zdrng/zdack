//! Pattern: idempotency keys – a repeated command must not happen twice.
//!
//! The shell generates a fresh random key per user intent (randomness is a shell concern)
//! and sends the same key on every retry. The core remembers each used key with the request it
//! was used for: the same request again is a no-op, another request with the key is refused.
//! Spec properties P8, P12 and F9 in `server-core` check this.

use crate::untrusted::FromUntrusted;
use alloc::string::String;

/// A 128-bit key, written as 32 hex digits (hyphens allowed, like a UUID).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct IdempotencyKey(u128);

/// Why a key was rejected.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IdempotencyKeyError {
    /// Not exactly 32 hex digits after removing hyphens.
    Malformed,
}

impl IdempotencyKey {
    /// Wraps a raw value. For tests and for shells that already hold a `u128`.
    #[must_use]
    pub const fn from_raw(raw: u128) -> Self {
        Self(raw)
    }

    /// The raw value.
    #[must_use]
    pub const fn get(self) -> u128 {
        self.0
    }
}

impl FromUntrusted<String> for IdempotencyKey {
    type Error = IdempotencyKeyError;

    fn from_untrusted(raw: String) -> Result<Self, Self::Error> {
        let hex: String = raw.chars().filter(|c| *c != '-').collect();
        if hex.len() != 32 || !hex.chars().all(|c| c.is_ascii_hexdigit()) {
            return Err(IdempotencyKeyError::Malformed);
        }
        u128::from_str_radix(&hex, 16)
            .map(Self)
            .map_err(|_overflow| IdempotencyKeyError::Malformed)
    }
}
