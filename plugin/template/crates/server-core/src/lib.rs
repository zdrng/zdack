//! # server-core – the provable heart of the backend
//!
//! `decide(&State, &Envelope) -> Result<Vec<Event>, DecideError>` and
//! `apply(State, &Event) -> State` are pure and total, and so is
//! `query(&State, &QueryEnvelope) -> Result<View, QueryError>`. The HTTP shell only parses,
//! calls them, stores events and renders responses.
//!
//! Complete mediation: every write and every read goes through these functions. A shell
//! cannot construct an `Event`, change a `State` or read one (trybuild cases in `tests/ui`).
//!
//! Read `spec.rs` first: it is the only file a human has to review.

#![cfg_attr(not(test), no_std)]

extern crate alloc;

pub mod auth;
pub mod logic;
pub mod model;
pub mod read;
pub mod spec;

#[cfg(test)]
mod model_check;
#[cfg(kani)]
mod proofs;

pub use auth::{Actor, Authenticated, Sessions};
pub use logic::{
    DecideError, Envelope, Event, GuestCmd, Request, UserCmd, apply, apply_all, decide,
};
pub use model::State;
pub use read::{Load, Query, QueryEnvelope, QueryError, Row, TodoView, View, answer, needs, query};
