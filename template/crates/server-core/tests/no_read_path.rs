//! A debug string is a read path too. Outside the core (this test links the crate as a shell
//! does), a `Ledger`'s `Debug` shows nothing of its content; reads go through `Ledger::query`.
//! And the journal a shell persists restores to a ledger that answers the same. A record that
//! cannot be written changes nothing and answers nothing, for a write and for a read.

use domain::{IdempotencyKey, Secret, Title, Untrusted, UserId};
use server_core::{
    Accepted, Actor, Authenticated, Entry, Envelope, EventKind, Ledger, Query, QueryEnvelope,
    Request, Sessions, UserCmd,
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
        tx.commit(decision, |record| {
            journal.extend(record.entry());
            Ok::<(), Infallible>(())
        })
    });
    assert!(
        matches!(outcome, Ok(Ok(Accepted::Now(_)))),
        "the todo was created"
    );
    assert_eq!(journal.len(), 1, "one accepted request, one entry");
    let told = |o: &Result<server_core::Outcome, Infallible>| {
        o.as_ref()
            .ok()
            .and_then(|o| o.as_ref().ok())
            .map(Accepted::told)
    };
    let created = told(&outcome);
    assert!(
        matches!(
            created.as_deref(),
            Some([EventKind::Created { id, owner, .. }]) if id.get() == 0 && owner.get() == 1
        ),
        "a create is told its new todo, without the key's record: {created:?}"
    );
    let retried = ledger.transact(|tx| {
        let decision = tx.decide(&envelope);
        tx.commit(decision, |record| {
            journal.extend(record.entry());
            Ok::<(), Infallible>(())
        })
    });
    assert!(
        matches!(retried, Ok(Ok(Accepted::Retry(_)))),
        "the same request again is a retry"
    );
    assert_eq!(told(&retried), created, "told the same todo again");
    assert_eq!(journal.len(), 1, "and not journaled");
    assert_eq!(format!("{ledger:?}"), "Ledger { state: State { .. } }");

    let mine = QueryEnvelope {
        reader: alice().unwrap(),
        query: Query::MyTodos,
    };
    let restored = Ledger::restore(journal).unwrap();
    let read = |l: &Ledger| l.query(&mine, |_| Ok::<(), Infallible>(()));
    assert_eq!(read(&restored), read(&ledger), "same answers");
}

#[test]
fn a_failed_record_changes_nothing_and_answers_nothing() {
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
        tx.commit(decision, |_record| Err("disk full"))
    });
    assert_eq!(failed, Err("disk full"), "no outcome, only the failure");
    // Nothing was applied: the same key is still fresh, so the retry is carried out.
    let retried = ledger.transact(|tx| {
        let decision = tx.decide(&envelope);
        tx.commit(decision, |_record| Ok::<(), Infallible>(()))
    });
    assert!(
        matches!(retried, Ok(Ok(Accepted::Now(_)))),
        "the retry is decided afresh and carried out"
    );
    let again = ledger.transact(|tx| {
        let decision = tx.decide(&envelope);
        tx.commit(decision, |_record| Ok::<(), Infallible>(()))
    });
    assert_eq!(
        again.map(|outcome| outcome.map(|accepted| accepted.told())),
        retried.map(|outcome| outcome.map(|accepted| accepted.told())),
        "and once: the next retry is told the same"
    );
    let mine = QueryEnvelope {
        reader: alice().unwrap(),
        query: Query::MyTodos,
    };
    assert_eq!(
        ledger.query(&mine, |_answer| Err("log closed")),
        Err("log closed"),
        "a read whose line cannot be written is not answered"
    );
}
