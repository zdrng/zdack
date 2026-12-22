//! Symbolic proofs with Kani (https://github.com/model-checking/kani).
//! `kani::any()` stands for EVERY possible value: Kani checks all of them at once.
//!
//! Run:  cargo kani -p app-core
//!
//! As in `server-core`: value-level lemmas over small pure functions. The model checker
//! shows that `update` uses them correctly; whole `update` steps over the `BTreeMap` of
//! pending requests are its job, not Kani's.

use crate::model::RequestId;
use crate::update::issue_request;

/// I3, P10 and F13, for EVERY counter and EVERY moment of a confirmed change no later than it:
/// a request issued now never counts as sent before that change (a reload is never stale), and a
/// request counts as sent before a change confirmed at counter `next` exactly when its ID is
/// below `next`, i.e. exactly when it was issued before the change.
#[kani::proof]
fn a_request_is_stale_exactly_when_it_was_sent_before_the_change() {
    let next: u64 = kani::any();
    let change: u64 = kani::any();
    // Assumption: a change is confirmed at the counter of its time, and the counter never falls (I3).
    kani::assume(change <= next);
    if let Some((id, _)) = issue_request(next) {
        assert!(!id.sent_before(change));
    }
    let earlier: u64 = kani::any();
    assert!(RequestId::from_raw(earlier).sent_before(next) == (earlier < next));
}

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

// ───────────── Contracts ─────────────
// The contract stands at the function (`kani::requires`/`kani::ensures`); a contract without its
// harness here is never checked, which verify.sh reports.

/// `issue_request` meets its contract for EVERY counter value.
#[kani::proof_for_contract(issue_request)]
fn issue_request_meets_its_contract() {
    let _ = issue_request(kani::any());
}
