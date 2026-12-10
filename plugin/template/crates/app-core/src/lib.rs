//! # app-core – the provable heart of every UI
//!
//! Elm-style: `update(Model, Event) -> (Model, Vec<Effect>)` and `view(&Model) -> ViewModel`,
//! both pure and total. Effects (HTTP calls) are returned as DATA; the shell executes them
//! and feeds the results back as events. That is why this crate needs no I/O and can be
//! checked exhaustively – and why Android, iOS and web shells behave identically.
//!
//! Read `spec.rs` first: it is the only file a human has to review.

#![cfg_attr(not(test), no_std)]

extern crate alloc;

pub mod model;
pub mod spec;
pub mod update;
pub mod view;

#[cfg(test)]
mod catalogue;
#[cfg(test)]
mod model_check;
#[cfg(kani)]
mod proofs;

pub use model::{
    ApiCall, ApiFailure, ApiResult, Draft, Effect, Event, Model, Pending, Remote, RequestId,
    TodoItem,
};
pub use update::update;
pub use view::{ItemView, ViewModel, view};
