//! Symbolic proofs with Kani (https://github.com/model-checking/kani).
//! `kani::any()` stands for EVERY possible value: Kani checks all of them at once.
//!
//! Run:  cargo kani -p server-core

use crate::auth::Authenticated;
use crate::logic::{Envelope, GuestCmd, Request, UserCmd, decide};
use crate::model::State;
use crate::spec;
use alloc::string::String;
use domain::{IdempotencyKey, Title, TodoId, Untrusted, UserId};

fn any_key() -> IdempotencyKey {
    IdempotencyKey::from_raw(kani::any())
}

fn title() -> Title {
    Untrusted::new(String::from("x")).parse().unwrap()
}

/// For EVERY counter value, user and key: a create step satisfies the whole spec.
/// (The model checker cannot reach counter values near `u32::MAX`.)
#[kani::proof]
#[kani::unwind(4)]
fn create_is_correct_for_every_counter_value() {
    let mut s = State::default();
    s.next_id = kani::any();
    let env = Envelope {
        key: any_key(),
        request: Request::User(
            Authenticated::assume(UserId::from_raw(kani::any())),
            UserCmd::Create { title: title() },
        ),
    };
    assert!(spec::check_step(decide, &s, &env).is_ok());
}

/// For EVERY owner, requester, target ID and key: complete/delete satisfy the whole spec.
#[kani::proof]
#[kani::unwind(4)]
fn only_the_owner_can_mutate() {
    let owner = UserId::from_raw(kani::any());
    let setup = Envelope {
        key: IdempotencyKey::from_raw(0),
        request: Request::User(
            Authenticated::assume(owner),
            UserCmd::Create { title: title() },
        ),
    };
    let s = match decide(&State::default(), &setup) {
        Ok(events) => crate::logic::apply_all(State::default(), &events),
        Err(_) => State::default(),
    };
    let id = TodoId::from_raw(kani::any());
    let cmd = if kani::any() {
        UserCmd::Complete { id }
    } else {
        UserCmd::Delete { id }
    };
    let env = Envelope {
        key: any_key(),
        request: Request::User(Authenticated::assume(UserId::from_raw(kani::any())), cmd),
    };
    assert!(spec::check_step(decide, &s, &env).is_ok());
}

/// For EVERY counter value and key: a guest only ever logs.
#[kani::proof]
#[kani::unwind(4)]
fn guests_can_only_log() {
    let mut s = State::default();
    s.next_id = kani::any();
    let env = Envelope {
        key: any_key(),
        request: Request::Guest(GuestCmd::Log {
            message: String::new(),
        }),
    };
    assert!(spec::check_step(decide, &s, &env).is_ok());
}
