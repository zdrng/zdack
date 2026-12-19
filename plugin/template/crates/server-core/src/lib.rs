//! # server-core – the provable heart of the backend
//!
//! `decide(&State, &Envelope) -> Result<Vec<Event>, DecideError>` and
//! `apply(State, &Event) -> State` are pure and total, and so is
//! `query(&State, &QueryEnvelope) -> Result<View, QueryError>`. All three are crate-private:
//! a shell holds a [`Ledger`] and reaches them only through its commit boundary.
//!
//! ```text
//! write: ledger.transact(|tx| { let d = tx.decide(&envelope); tx.commit(d, record) })
//! read:  ledger.query(&query_envelope, record)
//! boot:  Ledger::restore(stored_journal)
//! replay: ledger.rerun().command(key, &claim, record)   (a request log, line by line)
//! ```
//!
//! Write-ahead: `record` (the shell's log line and journal entry) runs first; only when it
//! succeeded is a decision applied and its outcome, or a read's answer, returned.
//!
//! Complete mediation: every write and every read goes through the core. A shell cannot
//! construct an `Event`, apply one, change or read a `State` or a `Ledger`, or commit a decision
//! on another snapshot than the one it was made on (trybuild cases in `tests/ui`).
//!
//! Read `spec.rs` first: it is the only file a human has to review.

#![cfg_attr(not(test), no_std)]

extern crate alloc;

pub mod auth;
pub mod ledger;
pub mod logic;
pub mod model;
pub mod read;
pub mod spec;

#[cfg(test)]
mod catalogue;
#[cfg(test)]
mod incident;
#[cfg(test)]
mod model_check;
#[cfg(kani)]
mod proofs;

pub use auth::{Actor, Authenticated, Sessions};
pub use ledger::{Decision, Divergence, Entry, Ledger, Record, Rerun, RestoreError, Tx};
pub use logic::{
    Accepted, Claim, DecideError, Envelope, Event, EventKind, GuestCmd, Outcome, Request, UserCmd,
};
pub use model::State;
pub use read::{Load, Query, QueryEnvelope, QueryError, Row, TodoView, View, answer, needs};
