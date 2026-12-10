//! A debug string is a read path too. Outside the core (this test links the crate as a shell
//! does), a `Ledger`'s `Debug` shows nothing of its content; reads go through `Ledger::query`.
//! And the journal a shell persists restores to a ledger that answers the same.

use domain::{IdempotencyKey, Secret, Title, Untrusted, UserId};
use server_core::{
    Actor, Authenticated, Entry, Envelope, Ledger, Query, QueryEnvelope, Request, Sessions, UserCmd,
};
use std::convert::Infallible;

/// Alice's proof of login, the way a shell gets one.
fn alice() -> Option<Authenticated> {
    let mut sessions = Sessions::default();
    sessions.insert(Secret::new("token".to_owned()), UserId::from_raw(1));
    match sessions.authenticate(Some(&Secret::new("token".to_owned()))) {
        Actor::User(alice) => Some(alice),
        Actor::Guest => None,
    }
}

#[test]
fn ledger_debug_shows_no_content_and_its_journal_restores() {
    let title: Title = Untrusted::new("secret plan".to_owned()).parse().unwrap();
    let envelope = Envelope {
        key: IdempotencyKey::from_raw(1),
        request: Request::User(alice().unwrap(), UserCmd::Create { title }),
    };
    let mut ledger = Ledger::default();
    let mut journal: Vec<Entry> = Vec::new();
    let outcome = ledger.transact(|tx| {
        let decision = tx.decide(&envelope);
        tx.commit(decision, |entry| {
            journal.push(entry.clone());
            Ok::<(), Infallible>(())
        })
    });
    assert!(
        matches!(outcome, Ok(Ok(ref events)) if !events.is_empty()),
        "the todo was created"
    );
    assert_eq!(journal.len(), 1, "one accepted request, one entry");
    assert_eq!(format!("{ledger:?}"), "Ledger { state: State { .. } }");

    let mine = QueryEnvelope {
        reader: alice().unwrap(),
        query: Query::MyTodos,
    };
    let restored = Ledger::restore(journal).unwrap();
    assert_eq!(restored.query(&mine), ledger.query(&mine), "same answers");
}

#[test]
fn a_failed_persist_changes_nothing() {
    let envelope = Envelope {
        key: IdempotencyKey::from_raw(1),
        request: Request::User(
            alice().unwrap(),
            UserCmd::Log {
                message: "hi".into(),
            },
        ),
    };
    let mut ledger = Ledger::default();
    let failed = ledger.transact(|tx| {
        let decision = tx.decide(&envelope);
        tx.commit(decision, |_entry| Err("disk full"))
    });
    assert_eq!(failed, Err("disk full"));
    // Nothing was applied: the same key is still fresh, so the retry is carried out.
    let retried = ledger.transact(|tx| {
        let decision = tx.decide(&envelope);
        tx.commit(decision, |_entry| Ok::<(), Infallible>(()))
    });
    assert!(
        matches!(retried, Ok(Ok(ref events)) if !events.is_empty()),
        "the retry is not a duplicate"
    );
}
