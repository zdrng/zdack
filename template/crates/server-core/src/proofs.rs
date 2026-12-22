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

use crate::auth::Authenticated;
use crate::ledger::Entry;
use crate::logic::{
    Claim, DecideError, Envelope, EventKind, GuestCmd, Request, UserCmd, advance, complete,
    completed, decide_guest, delete, issue_id, key_check, owns, reopen, reopened,
};
use crate::model::{KeyUse, Todo};
use crate::read::{Query, QueryEnvelope, QueryError, Row, TodoView, View, answer, visible};
use alloc::string::String;
use alloc::vec;
use domain::{Title, TitleError, TodoId, Untrusted, UserId};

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
    // Assumption: `u32::MAX` is never issued (`issue_id`), and a restore refuses an entry with it (P11).
    kani::assume(raw != u32::MAX);
    let after = advance(next_id, TodoId::from_raw(raw));
    assert!(after > raw && after >= next_id);
}

// ───────────── Contracts ─────────────
// The contract stands at the function (`kani::requires`/`kani::ensures`); a contract without its
// harness here is never checked, which verify.sh reports.

/// `issue_id` meets its contract for EVERY counter value.
#[kani::proof_for_contract(issue_id)]
fn issue_id_meets_its_contract() {
    let _ = issue_id(kani::any());
}

/// `advance` meets its contract for EVERY counter value and EVERY ID it may be called with.
#[kani::proof_for_contract(advance)]
fn advance_meets_its_contract() {
    let _ = advance(kani::any(), TodoId::from_raw(kani::any()));
}

// ───────────── Authority: lemmas over one todo, one row, one guest command ─────────────
// The model checker covers how `decide` and `query` look rows up in the `BTreeMap` state;
// these lemmas cover the rules themselves for EVERY user ID, todo ID and flag.

/// One valid title. Its content is irrelevant to these rules.
fn title() -> Title {
    let parsed: Result<Title, TitleError> = Untrusted::new(String::from("t")).parse();
    assert!(parsed.is_ok());
    match parsed {
        Ok(title) => title,
        Err(_) => kani::panic("unreachable: \"t\" is a valid title"),
    }
}

/// P2 and P3 at the value level, for EVERY actor, owner, todo ID and done flag: only the
/// owner of a todo gets the ownership proof, so only they can complete, reopen or delete it, and
/// the events made from the proof name exactly that todo and that owner. A missing todo and a
/// foreign one are refused alike.
#[kani::proof]
#[kani::unwind(3)]
fn only_the_owner_can_mutate_a_todo() {
    let actor = UserId::from_raw(kani::any());
    let id = TodoId::from_raw(kani::any());
    let todo = Todo {
        owner: UserId::from_raw(kani::any()),
        title: title(),
        done: kani::any(),
    };
    let found = if kani::any() { Some(&todo) } else { None };
    match owns(actor, id, found) {
        Ok(proof) => {
            assert!(found.is_some() && todo.owner == actor);
            let which: u8 = kani::any();
            let events = match which {
                0 => complete(&proof),
                1 => reopen(&proof),
                _ => delete(&proof),
            };
            for e in &events {
                match e.kind() {
                    EventKind::Completed { id: target, by }
                    | EventKind::Reopened { id: target, by }
                    | EventKind::Deleted { id: target, by } => {
                        assert!(*target == id && *by == todo.owner);
                    }
                    EventKind::Created { .. }
                    | EventKind::Logged { .. }
                    | EventKind::KeyUsed { .. } => {
                        kani::panic("complete/reopen/delete make only their own events");
                    }
                }
            }
        }
        Err(DecideError::NotFound) => {
            assert!(found.is_none() || todo.owner != actor);
        }
        Err(DecideError::IdSpaceExhausted | DecideError::KeyReused) => {
            kani::panic("ownership never exhausts IDs or reuses a key");
        }
    }
}

/// P1 at the value level: a guest can only log. `decide_guest` takes no state, so this holds
/// in every state; `decide` adds only the `KeyUsed` of the envelope. (The message is copied,
/// never inspected, so its content does not matter.)
#[kani::proof]
fn a_guest_can_only_log() {
    let events = decide_guest(&GuestCmd::Log {
        message: String::new(),
    });
    assert!(events.len() == 1);
    for e in &events {
        match e.kind() {
            EventKind::Logged { actor, .. } => assert!(actor.is_none()),
            EventKind::Created { .. }
            | EventKind::Completed { .. }
            | EventKind::Reopened { .. }
            | EventKind::Deleted { .. }
            | EventKind::KeyUsed { .. } => {
                kani::panic("a guest triggered something other than a log");
            }
        }
    }
}

/// P7 at the value level, for EVERY reader and two rows with EVERY ID, owner and done flag,
/// possibly duplicated: whatever the shell loaded, the visibility filter every read goes
/// through keeps only rows the reader owns, unchanged, and asking for one todo returns it only
/// if the reader owns it. Over-fetching cannot leak. (The list's sorting and deduplication
/// only reorder and drop items; the model checker covers `answer` and `query` as a whole.)
#[kani::proof]
#[kani::unwind(3)]
fn a_view_never_contains_a_foreign_todo() {
    let shared = title();
    let row = || Row {
        id: TodoId::from_raw(kani::any()),
        owner: UserId::from_raw(kani::any()),
        title: shared.clone(),
        done: kani::any(),
    };
    let rows = [row(), row()];
    let reader = UserId::from_raw(kani::any());
    let is_visible = |v: &TodoView| {
        rows.iter()
            .any(|r| r.id == v.id && r.owner == reader && r.done == v.done)
    };

    let listed = visible(reader, &rows);
    assert!(listed.len() <= rows.len());
    for v in &listed {
        assert!(is_visible(v));
    }

    let id = TodoId::from_raw(kani::any());
    let q = QueryEnvelope {
        reader: Authenticated::assume(reader),
        query: Query::Todo { id },
    };
    match answer(&q, &rows) {
        Ok(View::Todo(v)) => assert!(v.id == id && is_visible(&v)),
        Ok(View::Todos(_)) => kani::panic("one todo was asked for"),
        Err(QueryError::NotFound) => {
            assert!(!rows.iter().any(|r| r.id == id && r.owner == reader));
        }
    }
}

// ───────────── Noninterference: a foreign todo tells nothing ─────────────

/// N1 at the value level, for EVERY actor, todo ID and two foreign todos (EVERY owner other than
/// the actor, EVERY ID and done flag): what the ownership rule and the read path answer about a
/// todo the actor does not own does not depend on that todo at all; both answer exactly as for
/// a missing todo. So another user's todo, its owner and its status never show in a refusal or a
/// view. (One fixed title: neither rule reads the title of a todo it refuses, and strings make
/// Kani slow. The model checker's N1 covers titles, lists and whole states.)
#[kani::proof]
#[kani::unwind(2)]
fn a_foreign_todo_tells_nothing() {
    let actor = UserId::from_raw(kani::any());
    let id = TodoId::from_raw(kani::any());
    let foreign = || Todo {
        owner: UserId::from_raw(kani::any()),
        title: title(),
        done: kani::any(),
    };
    let (a, b) = (foreign(), foreign());
    // Assumption: the lemma is about foreign todos; `only_the_owner_can_mutate_a_todo` covers one's own.
    kani::assume(a.owner != actor && b.owner != actor);

    let refusal = |found: Option<&Todo>| owns(actor, id, found).err();
    assert!(refusal(None) == Some(DecideError::NotFound));
    assert!(refusal(Some(&a)) == refusal(None) && refusal(Some(&b)) == refusal(None));

    let row = |t: &Todo| Row {
        id: TodoId::from_raw(kani::any()),
        owner: t.owner,
        title: t.title.clone(),
        done: t.done,
    };
    let (ra, rb) = (row(&a), row(&b));
    assert!(visible(actor, core::slice::from_ref(&ra)).is_empty());
    assert!(visible(actor, core::slice::from_ref(&rb)).is_empty());
    let q = QueryEnvelope {
        reader: Authenticated::assume(actor),
        query: Query::Todo { id },
    };
    let missing = |ans: Result<View, QueryError>| matches!(ans, Err(QueryError::NotFound));
    assert!(missing(answer(&q, &[])));
    assert!(missing(answer(&q, core::slice::from_ref(&ra))));
    assert!(missing(answer(&q, core::slice::from_ref(&rb))));
}

// ───────────── Journal: an entry claims exactly the request that was decided ─────────────

/// Restore trusts a journal entry's claim of who asked, and decides that claim again: for EVERY
/// user and todo ID, the claim a commit journals names exactly the requester and the command,
/// and the request restore rebuilds from it is that request again. (Which events restore then
/// accepts is the model checker's: `restore_accepts_only_what_the_core_decides`.)
#[kani::proof]
#[kani::unwind(2)]
fn a_journal_claim_names_exactly_the_decided_request() {
    let user = UserId::from_raw(kani::any());
    let id = TodoId::from_raw(kani::any());
    let completes: bool = kani::any();
    let cmd = if completes {
        UserCmd::Complete { id }
    } else {
        UserCmd::Delete { id }
    };
    let claim = Claim::of(&Request::User(Authenticated::assume(user), cmd));
    match &claim {
        Claim::User(who, UserCmd::Complete { id: target }) => {
            assert!(*who == user && *target == id && completes);
        }
        Claim::User(who, UserCmd::Delete { id: target }) => {
            assert!(*who == user && *target == id && !completes);
        }
        Claim::User(_, UserCmd::Create { .. } | UserCmd::Reopen { .. } | UserCmd::Log { .. })
        | Claim::Guest(_) => {
            kani::panic("the claim names another command");
        }
    }
    match claim.request() {
        Request::User(who, UserCmd::Complete { id: target } | UserCmd::Delete { id: target }) => {
            assert!(who.user() == user && target == id);
        }
        Request::User(_, UserCmd::Create { .. } | UserCmd::Reopen { .. } | UserCmd::Log { .. })
        | Request::Guest(_) => {
            kani::panic("restore rebuilt another request");
        }
    }
}

// ───────────── Frame: an event changes only what its command's footprint names ─────────────

/// U2 at the value level, for EVERY owner and done flag: completing a todo changes only its
/// status, never its owner or title. (That it touches no other todo, no counter and no key is
/// `changes_only` in every reachable state of the model checker: `apply` over a two-entry
/// `BTreeMap` does not finish under Kani within minutes.)
#[kani::proof]
#[kani::unwind(3)]
fn completing_changes_only_the_status() {
    let before = Todo {
        owner: UserId::from_raw(kani::any()),
        title: title(),
        done: kani::any(),
    };
    let after = completed(&before);
    assert!(after.done && after.owner == before.owner && after.title == before.title);
}

/// U6 at the value level, for EVERY owner and done flag: reopening a todo changes only its
/// status, never its owner or title.
#[kani::proof]
#[kani::unwind(3)]
fn reopening_changes_only_the_status() {
    let before = Todo {
        owner: UserId::from_raw(kani::any()),
        title: title(),
        done: kani::any(),
    };
    let after = reopened(&before);
    assert!(!after.done && after.owner == before.owner && after.title == before.title);
}

// ───────────── Idempotency: a key never applies two different requests ─────────────

/// A request for one todo, with EVERY user, todo ID and kind (complete, reopen or delete).
fn any_claim() -> Claim {
    let user = UserId::from_raw(kani::any());
    let id = TodoId::from_raw(kani::any());
    let which: u8 = kani::any();
    let cmd = match which {
        0 => UserCmd::Complete { id },
        1 => UserCmd::Reopen { id },
        _ => UserCmd::Delete { id },
    };
    Claim::User(user, cmd)
}

/// P12 and F9 at the value level, for EVERY two such requests and EVERY original outcome of one
/// event: an unused key decides nothing yet; a key first used for exactly this request is a retry,
/// told exactly what the first one was told; a key first used for any other request (another
/// user, todo or kind) is refused as reused. (`decide` looks the key up per requester; the model
/// checker covers the lookup and every other kind of request.)
#[kani::proof]
#[kani::unwind(3)]
fn a_key_is_a_retry_only_for_the_same_request() {
    let (first, now) = (any_claim(), any_claim());
    let (id, by) = (TodoId::from_raw(kani::any()), UserId::from_raw(kani::any()));
    let record = KeyUse {
        claim: first.clone(),
        told: vec![EventKind::Completed { id, by }],
    };
    assert!(key_check(None, &now).is_none());
    match key_check(Some(&record), &now) {
        Some(Ok(again)) => {
            assert!(first == now);
            assert!(matches!(
                again.as_slice(),
                [EventKind::Completed { id: i, by: b }] if *i == id && *b == by
            ));
        }
        Some(Err(DecideError::KeyReused)) => assert!(first != now),
        Some(Err(DecideError::NotFound | DecideError::IdSpaceExhausted)) | None => {
            kani::panic("a used key is a retry or reused, nothing else");
        }
    }
}
