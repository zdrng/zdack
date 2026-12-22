//! # gate-core – controlling a program we did not write
//!
//! The pattern for an external program (`references/outside.md`): commands are [`Requested`],
//! what is shown as fact is [`Observed`], and the difference between the two is on the screen.
//!
//! [`Requested`]: domain::Requested
//! [`Observed`]: domain::Observed

#![cfg_attr(not(test), no_std)]

extern crate alloc;

pub mod logic;
pub mod model;
pub mod spec;

pub use logic::{update, view};
pub use model::{
    App, Change, Command, Drift, Effect, Event, Model, Report, ReportError, Rule, RuleName, Screen,
    Shown,
};

#[cfg(test)]
mod model_check;
