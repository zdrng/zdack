//! # server-core – the provable heart of the backend
//!
//! `decide(&State, &Envelope) -> Result<Vec<Event>, DecideError>` and
//! `apply(State, &Event) -> State` are pure and total. The HTTP shell only parses,
//! calls them, stores events and renders responses.
//!
//! Read `spec.rs` first: it is the only file a human has to review.

#![cfg_attr(not(test), no_std)]

extern crate alloc;

pub mod auth;
pub mod logic;
pub mod model;
pub mod spec;

#[cfg(test)]
mod model_check;
#[cfg(kani)]
mod proofs;

pub use auth::{Actor, Authenticated, Sessions};
pub use logic::{
    DecideError, Envelope, Event, GuestCmd, Request, UserCmd, apply, apply_all, decide, list_for,
};
pub use model::{State, Todo};
