//! # THE SPECIFICATION
//!
//! The only file a human has to read and approve. Everything else may be written by an
//! AI, as long as it satisfies these properties. Changing this file requires the user's
//! explicit approval (enforced by the zdack hooks).
//!
//! * `I…` invariants – hold in every reachable state
//! * `P…` safety     – nothing bad happens
//! * `F…` progress   – the intended thing actually happens
//!
//! Safety alone is not enough: a server that ignores every request satisfies all `P…`.
//! The "spec has teeth" test in `model_check.rs` proves that the `F…` properties rule
//! such implementations out.
//!
//! Writes are judged by `check_step`, reads by `check_query`. That a read changes nothing is
//! guaranteed by types: `query` takes `&State` and returns a view, no events.

use crate::logic::{DecideError, Envelope, Event, GuestCmd, Request, UserCmd, apply_all};
use crate::model::State;
use crate::read::{Query, QueryEnvelope, QueryError, TodoView, View};
use alloc::vec::Vec;
use domain::TodoId;

/// The result of `decide`.
pub type Outcome = Result<Vec<Event>, DecideError>;

/// The shape of a `decide` function. The spec can judge any implementation,
/// including deliberately broken ones (see the teeth test).
pub type Decide = fn(&State, &Envelope) -> Outcome;

/// The result of `query`.
pub type Answer = Result<View, QueryError>;

/// The shape of a `query` function, so the spec can judge broken ones too.
pub type Ask = fn(&State, &QueryEnvelope) -> Answer;

fn items(ans: &Answer) -> &[TodoView] {
    match ans {
        Ok(View::Todos(items)) => items,
        Ok(View::Todo(item)) => core::slice::from_ref(item),
        Err(QueryError::NotFound) => &[],
    }
}

fn domain_events(out: &Outcome) -> impl Iterator<Item = &Event> {
    out.iter()
        .flatten()
        .filter(|e| !matches!(e, Event::KeyUsed { .. }))
}

fn actor_of(req: &Request) -> Option<domain::UserId> {
    match req {
        Request::Guest(_) => None,
        Request::User(a, _) => Some(a.user()),
    }
}

// ───────────── Invariants ─────────────

/// I1 – IDs are unique: every assigned ID is below the counter,
/// and no todo is both active and deleted.
#[must_use]
pub fn ids_consistent(s: &State) -> bool {
    s.todos.keys().all(|id| id.get() < s.next_id)
        && s.deleted.iter().all(|id| id.get() < s.next_id)
        && s.todos.keys().all(|id| !s.deleted.contains(id))
}

// ───────────── Safety ─────────────

/// P1 – A guest never triggers anything other than logging.
#[must_use]
pub fn guest_only_logs(req: &Request, out: &Outcome) -> bool {
    match req {
        Request::Guest(_) => {
            domain_events(out).all(|e| matches!(e, Event::Logged { actor: None, .. }))
        }
        Request::User(..) => true,
    }
}

/// P2 – Nobody acts on behalf of someone else: every event names the requester.
#[must_use]
pub fn acts_only_as_self(req: &Request, out: &Outcome) -> bool {
    let me = actor_of(req);
    domain_events(out).all(|e| match e {
        Event::Created { owner, .. } => Some(*owner) == me,
        Event::Completed { by, .. } | Event::Deleted { by, .. } => Some(*by) == me,
        Event::Logged { actor, .. } => *actor == me,
        Event::KeyUsed { .. } => true,
    })
}

/// P3 – Only the owner can complete or delete a todo.
#[must_use]
pub fn only_owner_mutates(before: &State, out: &Outcome) -> bool {
    domain_events(out).all(|e| match e {
        Event::Completed { id, by } | Event::Deleted { id, by } => {
            before.todos.get(id).is_some_and(|t| t.owner == *by)
        }
        Event::Created { .. } | Event::Logged { .. } | Event::KeyUsed { .. } => true,
    })
}

/// P4 – A new todo gets an ID that was never used before.
#[must_use]
pub fn created_ids_fresh(before: &State, out: &Outcome) -> bool {
    domain_events(out).all(|e| match e {
        Event::Created { id, .. } => !before.todos.contains_key(id) && !before.deleted.contains(id),
        Event::Completed { .. }
        | Event::Deleted { .. }
        | Event::Logged { .. }
        | Event::KeyUsed { .. } => true,
    })
}

/// P5 – Deleted stays deleted. Forever.
#[must_use]
pub fn deleted_stays_deleted(before: &State, after: &State) -> bool {
    before
        .deleted
        .iter()
        .all(|id| after.deleted.contains(id) && !after.todos.contains_key(id))
}

/// P6 – A rejected request changes nothing (and does not use up its key).
#[must_use]
pub fn rejected_changes_nothing(before: &State, out: &Outcome, after: &State) -> bool {
    out.is_ok() || before == after
}

/// P7 – A view contains only todos the reader owns, exactly as they are stored.
#[must_use]
pub fn view_only_visible(s: &State, q: &QueryEnvelope, ans: &Answer) -> bool {
    items(ans).iter().all(|v| {
        s.todo(v.id)
            .is_some_and(|t| t.owner == q.reader.user() && t.title == v.title && t.done == v.done)
    })
}

/// P10 – A view answers the question asked: a list for the list; for one todo, that todo or
/// `NotFound`. With P7, a foreign todo and a missing one get the same answer.
#[must_use]
pub fn view_answers_query(q: &QueryEnvelope, ans: &Answer) -> bool {
    match (q.query, ans) {
        (Query::MyTodos, Ok(View::Todos(_))) | (Query::Todo { .. }, Err(QueryError::NotFound)) => {
            true
        }
        (Query::Todo { id }, Ok(View::Todo(v))) => v.id == id,
        (Query::MyTodos, Ok(View::Todo(_)) | Err(QueryError::NotFound))
        | (Query::Todo { .. }, Ok(View::Todos(_))) => false,
    }
}

/// P8 – Idempotency: repeating an accepted request (same key) changes nothing.
#[must_use]
pub fn retry_is_noop(before: &State, env: &Envelope, out: &Outcome, after: &State) -> bool {
    !before.is_key_used(env.key)
        || (matches!(out, Ok(events) if events.is_empty()) && before == after)
}

/// P9 – An accepted request uses up its key, so a retry cannot repeat it.
#[must_use]
pub fn accepted_uses_key(env: &Envelope, out: &Outcome, after: &State) -> bool {
    out.is_err() || after.is_key_used(env.key)
}

// ───────────── Progress (only for fresh keys: retries are covered by P8) ─────────────

/// F1 – A logged-in user can create a todo while IDs are left; afterwards exactly
/// this one new todo exists, open, owned by them.
#[must_use]
pub fn create_works(before: &State, env: &Envelope, after: &State) -> bool {
    let Request::User(who, UserCmd::Create { title }) = &env.request else {
        return true;
    };
    if before.is_key_used(env.key) || before.next_id == u32::MAX {
        return true;
    }
    let id = TodoId::from_raw(before.next_id);
    after.todos.len() == before.todos.len().saturating_add(1)
        && after
            .todo(id)
            .is_some_and(|t| t.owner == who.user() && t.title == *title && !t.done)
}

/// F2 – The owner can always complete their todo.
#[must_use]
pub fn owner_can_complete(before: &State, env: &Envelope, after: &State) -> bool {
    let Request::User(who, UserCmd::Complete { id }) = &env.request else {
        return true;
    };
    match before.todo(*id) {
        Some(t) if t.owner == who.user() && !before.is_key_used(env.key) => {
            after.todo(*id).is_some_and(|now| now.done)
        }
        Some(_) | None => true,
    }
}

/// F3 – The owner can always delete their todo.
#[must_use]
pub fn owner_can_delete(before: &State, env: &Envelope, after: &State) -> bool {
    let Request::User(who, UserCmd::Delete { id }) = &env.request else {
        return true;
    };
    match before.todo(*id) {
        Some(t) if t.owner == who.user() && !before.is_key_used(env.key) => {
            after.todo(*id).is_none() && after.deleted.contains(id)
        }
        Some(_) | None => true,
    }
}

/// F4 – Logging works for everyone and leaves exactly one entry.
#[must_use]
pub fn logging_is_recorded(before: &State, env: &Envelope, out: &Outcome) -> bool {
    let message = match &env.request {
        Request::Guest(GuestCmd::Log { message }) | Request::User(_, UserCmd::Log { message }) => {
            message
        }
        Request::User(
            _,
            UserCmd::Create { .. } | UserCmd::Complete { .. } | UserCmd::Delete { .. },
        ) => {
            return true;
        }
    };
    if before.is_key_used(env.key) {
        return true;
    }
    let expected = Event::Logged {
        actor: actor_of(&env.request),
        message: message.clone(),
    };
    let logged: Vec<&Event> = domain_events(out).collect();
    logged.as_slice() == [&expected]
}

/// F5 – The owner sees their own todos: the list holds each of them once, in ID order, and
/// asking for one of them by ID finds it.
#[must_use]
pub fn owner_sees_own(s: &State, q: &QueryEnvelope, ans: &Answer) -> bool {
    let me = q.reader.user();
    match q.query {
        Query::MyTodos => {
            let own: Vec<TodoId> = s
                .todos
                .iter()
                .filter(|(_, t)| t.owner == me)
                .map(|(id, _)| *id)
                .collect();
            let listed: Vec<TodoId> = items(ans).iter().map(|v| v.id).collect();
            listed == own
        }
        Query::Todo { id } => match s.todo(id) {
            Some(t) if t.owner == me => items(ans).iter().any(|v| v.id == id),
            Some(_) | None => true,
        },
    }
}

// ───────────── Everything together ─────────────

/// Judges one read of an implementation. `Err` names the first violated property.
///
/// # Errors
/// The identifier and name of the violated property.
pub fn check_query(ask: Ask, s: &State, q: &QueryEnvelope) -> Result<(), &'static str> {
    let ans = ask(s, q);
    let checks: [(bool, &'static str); 3] = [
        (view_only_visible(s, q, &ans), "P7 view_only_visible"),
        (view_answers_query(q, &ans), "P10 view_answers_query"),
        (owner_sees_own(s, q, &ans), "F5 owner_sees_own"),
    ];
    match checks.iter().find(|(ok, _)| !ok) {
        Some((_, name)) => Err(name),
        None => Ok(()),
    }
}

/// Judges one step of an implementation. `Err` names the first violated property.
///
/// # Errors
/// The identifier and name of the violated property.
pub fn check_step(decide: Decide, before: &State, env: &Envelope) -> Result<(), &'static str> {
    let out = decide(before, env);
    let after = match &out {
        Ok(events) => apply_all(before.clone(), events),
        Err(_) => before.clone(),
    };
    let req = &env.request;
    let checks: [(bool, &'static str); 14] = [
        (ids_consistent(before), "I1 ids_consistent (before)"),
        (guest_only_logs(req, &out), "P1 guest_only_logs"),
        (acts_only_as_self(req, &out), "P2 acts_only_as_self"),
        (only_owner_mutates(before, &out), "P3 only_owner_mutates"),
        (created_ids_fresh(before, &out), "P4 created_ids_fresh"),
        (
            deleted_stays_deleted(before, &after),
            "P5 deleted_stays_deleted",
        ),
        (
            rejected_changes_nothing(before, &out, &after),
            "P6 rejected_changes_nothing",
        ),
        (retry_is_noop(before, env, &out, &after), "P8 retry_is_noop"),
        (accepted_uses_key(env, &out, &after), "P9 accepted_uses_key"),
        (create_works(before, env, &after), "F1 create_works"),
        (
            owner_can_complete(before, env, &after),
            "F2 owner_can_complete",
        ),
        (owner_can_delete(before, env, &after), "F3 owner_can_delete"),
        (
            logging_is_recorded(before, env, &out),
            "F4 logging_is_recorded",
        ),
        (ids_consistent(&after), "I1 ids_consistent (after)"),
    ];
    match checks.iter().find(|(ok, _)| !ok) {
        Some((_, name)) => Err(name),
        None => Ok(()),
    }
}
