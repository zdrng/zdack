//! # domain – one definition of every rule
//!
//! Shared by `server-core`, `app-core` and (through the bindings) every shell.
//! A `Title` is valid in exactly the same way on the server, on Android and on the web.
//!
//! Core crate rules (enforced by `zdack.toml` + `scripts/verify.sh`):
//! `no_std`, no runtime dependencies, no `unsafe`, no panics.

#![cfg_attr(not(test), no_std)]

extern crate alloc;

pub mod id;
pub mod idempotency;
pub mod money;
pub mod non_empty;
pub mod observed;
pub mod secret;
pub mod title;
pub mod untrusted;
pub mod verdict;

pub use id::{TodoId, UserId};
pub use idempotency::{IdempotencyKey, IdempotencyKeyError};
pub use money::Cents;
pub use non_empty::NonEmpty;
pub use observed::{Assumed, Observed, Requested};
pub use secret::Secret;
pub use title::{Title, TitleError};
pub use untrusted::{FromUntrusted, Untrusted};
pub use verdict::{Verdict, first_violated};

#[cfg(kani)]
mod proofs;
#[cfg(test)]
mod props;
