//! Symbolic proofs with Kani (https://github.com/model-checking/kani).
//! `kani::any()` stands for EVERY possible value: Kani checks all of them at once.
//!
//! Run:  cargo kani -p server-core
//!
//! Kani proves the value-level lemmas the state machine relies on for value ranges the
//! model checker's small world cannot reach (here: every counter value). Whole steps
//! (`spec::check_step` over the `BTreeMap` state) are the model checker's job: under Kani
//! they are impractical (measured with Kani 0.68: 20 minutes or more and over 6 GB per
//! harness; two symbolic keys in one `BTreeMap` passed 15 GB within 5 minutes). The model
//! checker shows that `decide`/`apply` use these functions correctly, and its boundary
//! tests run the whole spec at `u32::MAX - 1` and `u32::MAX`.

use crate::logic::{advance, issue_id};
use domain::TodoId;

/// F1 / `IdSpaceExhausted`, for EVERY counter value: a create receives exactly the counter
/// as its ID, and is refused only when the counter is `u32::MAX`.
#[kani::proof]
fn the_issued_id_is_the_counter_for_every_value() {
    let next_id: u32 = kani::any();
    match issue_id(next_id) {
        Some(id) => {
            assert!(id.get() == next_id && next_id != u32::MAX);
        }
        None => {
            assert!(next_id == u32::MAX);
        }
    }
}

/// I1 and P4, for EVERY counter value: after a create the counter is above the new ID and
/// not below its old value. So every existing ID stays below the counter (I1), and the next
/// issued ID (the counter) differs from every earlier one (P4).
#[kani::proof]
fn the_counter_passes_every_issued_id() {
    let next_id: u32 = kani::any();
    let Some(id) = issue_id(next_id) else {
        return;
    };
    let after = advance(next_id, id);
    assert!(after > id.get() && after >= next_id);
}

/// `apply` replays stored events too, whose IDs need not equal the counter: for EVERY
/// counter value and EVERY created ID below `u32::MAX`, the counter never moves backwards
/// and ends up above that ID.
#[kani::proof]
fn the_counter_passes_every_replayed_id() {
    let (next_id, raw): (u32, u32) = (kani::any(), kani::any());
    kani::assume(raw != u32::MAX);
    let after = advance(next_id, TodoId::from_raw(raw));
    assert!(after > raw && after >= next_id);
}
