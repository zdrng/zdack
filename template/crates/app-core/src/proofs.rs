//! Symbolic proofs with Kani (https://github.com/model-checking/kani).
//! `kani::any()` stands for EVERY possible value: Kani checks all of them at once.
//!
//! Run:  cargo kani -p app-core
//!
//! As in `server-core`: value-level lemmas over small pure functions. The model checker
//! shows that `update` uses them correctly; whole `update` steps over the `BTreeMap` of
//! pending requests are its job, not Kani's.

use crate::update::issue_request;

/// I1 and "every effect is tracked", for EVERY counter value: a request receives exactly the
/// counter as its ID and the counter moves above it, so every pending ID stays below the
/// counter and no ID is issued twice. Refused only when the counter is `u64::MAX`.
#[kani::proof]
fn every_request_id_is_the_counter_and_the_counter_moves_past_it() {
    let next: u64 = kani::any();
    match issue_request(next) {
        Some((id, after)) => {
            assert!(id.get() == next && after > id.get() && next != u64::MAX);
        }
        None => {
            assert!(next == u64::MAX);
        }
    }
}
