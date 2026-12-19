//! Incidents from the request log, as core tests (`references/operations.md`, section 7).
//!
//! `server-shell replay <log> --emit-test <line>` replays a log up to that line and prints a test
//! for it: the state the accepted requests before it built, the request (or read) of that line,
//! the spec's judgement of the step, and the outcome the log records. Paste it at the end of this
//! file and rename it after what happened.
//! - **Red:** the code breaks the spec. Fix the code.
//! - **Green, but the logged outcome was wrong:** a property is missing. The incident is the
//!   first example for `/zdack:spec`.
//! - **Green and right:** not a bug. The test documents why.
//!
//! The tests at the end are what the shell prints for its recorded session; its test
//! `emitted_tests_compile_in_the_core` checks that it still prints exactly these.

use crate::auth::Authenticated;
use crate::ledger::Ledger;
use crate::logic::{
    Accepted, Claim, DecideError, Envelope, EventKind, GuestCmd, Outcome, UserCmd, decide,
};
use crate::model::State;
use crate::read::{Query, QueryEnvelope, QueryError, View, query};
use crate::spec::{self, Answer};
use core::convert::Infallible;
use domain::{IdempotencyKey, Title, TodoId, Untrusted, UserId};

/// A key as the log writes it, parsed like an `Idempotency-Key` header.
fn key(hex: &str) -> IdempotencyKey {
    Untrusted::new(hex.to_owned()).parse().unwrap()
}

/// A title as the log writes it, parsed like a request body's.
fn title(text: &str) -> Title {
    Untrusted::new(text.to_owned()).parse().unwrap()
}

const fn user(raw: u32) -> UserId {
    UserId::from_raw(raw)
}

const fn todo(raw: u32) -> TodoId {
    TodoId::from_raw(raw)
}

/// The request a log line claims.
fn envelope(key: IdempotencyKey, claim: &Claim) -> Envelope {
    Envelope {
        key,
        request: claim.request(),
    }
}

/// The read a log line claims.
fn reading(reader: UserId, query: Query) -> QueryEnvelope {
    QueryEnvelope {
        reader: Authenticated::assume(reader),
        query,
    }
}

/// The state after the accepted requests of a log, rerun in order through the ledger.
fn state_after(history: &[(IdempotencyKey, Claim)]) -> State {
    let mut rerun = Ledger::default().rerun();
    for (key, claim) in history {
        let outcome = rerun.command(*key, claim, |_| Ok::<(), Infallible>(()));
        assert!(
            matches!(outcome, Ok(Ok(Accepted::Now(_)))),
            "the history holds accepted requests only: {claim:?} gave {outcome:?}"
        );
    }
    rerun.ledger.state
}

/// An outcome as the log records it.
fn kinds(out: &Outcome) -> Result<Accepted<EventKind>, DecideError> {
    out.as_ref().map(Accepted::kinds).map_err(|e| *e)
}

/// An answer as the log records it: the IDs of the todos in the view.
fn ids(ans: &Answer) -> Result<Vec<TodoId>, QueryError> {
    match ans {
        Ok(View::Todos(items)) => Ok(items.iter().map(|v| v.id).collect()),
        Ok(View::Todo(item)) => Ok(vec![item.id]),
        Err(e) => Err(*e),
    }
}

// ─────────────── Incidents ───────────────

/// Line 3 of a request log written by `dev`: the accepted requests before it, then
/// this line, judged by the spec and decided as logged. Rename it after what happened.
#[test]
fn incident_line_3() {
    let before = state_after(&[(
        key("00000000000000000000000000000001"),
        Claim::User(
            user(1),
            UserCmd::Create {
                title: title("Buy milk"),
            },
        ),
    )]);
    let request = envelope(
        key("00000000000000000000000000000002"),
        &Claim::User(user(2), UserCmd::Complete { id: todo(0) }),
    );
    spec::check_step(decide, &before, &request).expect("the step obeys the spec");
    assert_eq!(
        kinds(&decide(&before, &request)),
        Err(DecideError::NotFound),
        "the outcome the log records"
    );
}

/// Line 4 of a request log written by `dev`: the accepted requests before it, then
/// this line, judged by the spec and decided as logged. Rename it after what happened.
#[test]
fn incident_line_4() {
    let before = state_after(&[(
        key("00000000000000000000000000000001"),
        Claim::User(
            user(1),
            UserCmd::Create {
                title: title("Buy milk"),
            },
        ),
    )]);
    let request = envelope(
        key("00000000000000000000000000000003"),
        &Claim::Guest(GuestCmd::Log {
            message: "hello".into(),
        }),
    );
    spec::check_step(decide, &before, &request).expect("the step obeys the spec");
    assert_eq!(
        kinds(&decide(&before, &request)),
        Ok(Accepted::Now(vec![
            EventKind::Logged {
                actor: None,
                message: "hello".into()
            },
            EventKind::KeyUsed {
                key: key("00000000000000000000000000000003"),
                claim: Claim::Guest(GuestCmd::Log {
                    message: "hello".into()
                }),
                told: vec![EventKind::Logged {
                    actor: None,
                    message: "hello".into()
                }]
            }
        ])),
        "the outcome the log records"
    );
}

/// Line 9 of a request log written by `dev`: the accepted requests before it, then
/// this line, judged by the spec and decided as logged. Rename it after what happened.
#[test]
fn incident_line_9() {
    let before = state_after(&[
        (
            key("00000000000000000000000000000001"),
            Claim::User(
                user(1),
                UserCmd::Create {
                    title: title("Buy milk"),
                },
            ),
        ),
        (
            key("00000000000000000000000000000003"),
            Claim::Guest(GuestCmd::Log {
                message: "hello".into(),
            }),
        ),
    ]);
    let read = reading(user(2), Query::Todo { id: todo(0) });
    spec::check_query(query, &before, &read).expect("the read obeys the spec");
    assert_eq!(
        ids(&query(&before, &read)),
        Err(QueryError::NotFound),
        "the answer the log records"
    );
}
