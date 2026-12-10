//! Exhaustive, bounded model checking of the specification.
//!
//! The world: 2 users + a guest, 3 todo IDs, 6 idempotency keys, up to 6 steps deep.
//! Every reachable state is visited and every possible request and every possible query is
//! checked in it. Within these bounds this is exhaustive, not random.

use crate::auth::{Actor, Authenticated, Sessions};
use crate::logic::{DecideError, Envelope, Event, GuestCmd, Request, UserCmd, apply_all, decide};
use crate::model::State;
use crate::read::{Query, QueryEnvelope, QueryError, Row, View, answer, query};
use crate::spec::{self, Answer, Ask, Decide, Outcome};
use alloc::vec;
use alloc::vec::Vec;
use domain::{IdempotencyKey, Secret, Title, TodoId, Untrusted, UserId};
use testkit::{Bounds, Failure, Stats, assert_caught, assert_holds, explore};

const USERS: [UserId; 2] = [UserId::from_raw(1), UserId::from_raw(2)];
const IDS: [TodoId; 3] = [
    TodoId::from_raw(0),
    TodoId::from_raw(1),
    TodoId::from_raw(2),
];
const KEYS: [IdempotencyKey; 6] = [
    IdempotencyKey::from_raw(1),
    IdempotencyKey::from_raw(2),
    IdempotencyKey::from_raw(3),
    IdempotencyKey::from_raw(4),
    IdempotencyKey::from_raw(5),
    IdempotencyKey::from_raw(6),
];
const BOUNDS: Bounds = Bounds {
    max_depth: 6,
    max_states: 200_000,
};

fn title() -> Title {
    Untrusted::new("t".to_owned()).parse().unwrap()
}

fn all_requests() -> Vec<Request> {
    let mut reqs = vec![Request::Guest(GuestCmd::Log {
        message: "hi".into(),
    })];
    for u in USERS {
        let a = || Authenticated::assume(u);
        reqs.push(Request::User(a(), UserCmd::Create { title: title() }));
        reqs.push(Request::User(
            a(),
            UserCmd::Log {
                message: "hi".into(),
            },
        ));
        for id in IDS {
            reqs.push(Request::User(a(), UserCmd::Complete { id }));
            reqs.push(Request::User(a(), UserCmd::Delete { id }));
        }
    }
    reqs
}

fn all_envelopes() -> Vec<Envelope> {
    let requests = all_requests();
    KEYS.iter()
        .flat_map(|key| {
            requests.iter().map(|request| Envelope {
                key: *key,
                request: request.clone(),
            })
        })
        .collect()
}

fn all_queries() -> Vec<QueryEnvelope> {
    let mut queries = Vec::new();
    for u in USERS {
        let reader = || Authenticated::assume(u);
        queries.push(QueryEnvelope {
            reader: reader(),
            query: Query::MyTodos,
        });
        for id in IDS {
            queries.push(QueryEnvelope {
                reader: reader(),
                query: Query::Todo { id },
            });
        }
    }
    queries
}

fn check_with(decide: Decide, ask: Ask) -> Result<Stats, Failure<State, Envelope>> {
    let queries = all_queries();
    explore(
        State::default(),
        &all_envelopes(),
        BOUNDS,
        |s, env| match decide(s, env) {
            Ok(events) => apply_all(s.clone(), &events),
            Err(_) => s.clone(),
        },
        |s, env| {
            for q in &queries {
                spec::check_query(ask, s, q)?;
            }
            spec::check_step(decide, s, env).map_err(Into::into)
        },
    )
}

#[test]
fn every_reachable_state_satisfies_the_spec() {
    let stats = assert_holds(check_with(decide, query));
    #[expect(
        clippy::print_stdout,
        reason = "shows the size of the explored state space"
    )]
    {
        println!(
            "OK: {} reachable states, {} transitions checked",
            stats.states, stats.transitions
        );
    }
}

// ───────────── The spec has teeth ─────────────
// Each broken implementation below must be CAUGHT. If one passes, the spec is too weak.

/// Ignores everything. Satisfies every safety property, must fail progress.
#[expect(
    clippy::unnecessary_wraps,
    reason = "must match the `Decide` signature"
)]
fn broken_noop(_: &State, _: &Envelope) -> Outcome {
    Ok(vec![])
}

/// Does everything that is asked, without checks.
#[expect(
    clippy::unnecessary_wraps,
    reason = "must match the `Decide` signature"
)]
fn broken_permissive(s: &State, env: &Envelope) -> Outcome {
    let me = match &env.request {
        Request::Guest(_) => None,
        Request::User(a, _) => Some(a.user()),
    };
    let by = me.unwrap_or(UserId::from_raw(0));
    let event = match &env.request {
        Request::Guest(GuestCmd::Log { message }) | Request::User(_, UserCmd::Log { message }) => {
            Event::Logged {
                actor: me,
                message: message.clone(),
            }
        }
        Request::User(_, UserCmd::Create { title }) => Event::Created {
            id: TodoId::from_raw(s.next_id),
            owner: by,
            title: title.clone(),
        },
        Request::User(_, UserCmd::Complete { id }) => Event::Completed { id: *id, by },
        Request::User(_, UserCmd::Delete { id }) => Event::Deleted { id: *id, by },
    };
    Ok(vec![event, Event::KeyUsed { key: env.key }])
}

/// Correct, except that it forgets idempotency.
fn broken_no_idempotency(s: &State, env: &Envelope) -> Outcome {
    let fresh = State {
        used_keys: alloc::collections::BTreeSet::default(),
        ..s.clone()
    };
    decide(&fresh, env)
}

/// Rejects everything. Never does harm, never does anything useful.
fn broken_rejects_all(_: &State, _: &Envelope) -> Outcome {
    Err(DecideError::NotFound)
}

/// Every row of the state, as a sloppy shell would load them: no `WHERE` clause, no
/// `ORDER BY`, and a join that repeats each row (reverse ID order, twice).
fn every_row(s: &State) -> Vec<Row> {
    let once = s.todos.iter().rev().map(|(id, t)| Row {
        id: *id,
        owner: t.owner,
        title: t.title.clone(),
        done: t.done,
    });
    once.clone().chain(once).collect()
}

/// Leaks: shows every todo to everyone, skipping the visibility rule.
fn broken_query_leaks(s: &State, q: &QueryEnvelope) -> Answer {
    let views = every_row(s).into_iter().map(|r| crate::read::TodoView {
        id: r.id,
        title: r.title,
        done: r.done,
    });
    match q.query {
        Query::MyTodos => Ok(View::Todos(views.collect())),
        Query::Todo { id } => views
            .into_iter()
            .find(|v| v.id == id)
            .map(View::Todo)
            .ok_or(QueryError::NotFound),
    }
}

/// Shows nothing. Never leaks, never useful.
fn broken_query_empty(_: &State, q: &QueryEnvelope) -> Answer {
    match q.query {
        Query::MyTodos => Ok(View::Todos(vec![])),
        Query::Todo { .. } => Err(QueryError::NotFound),
    }
}

/// Tells foreign todos apart from missing ones: an empty list instead of `NotFound`.
fn broken_query_tells_foreign_apart(s: &State, q: &QueryEnvelope) -> Answer {
    match (q.query, query(s, q)) {
        (Query::Todo { id }, Err(QueryError::NotFound)) if s.todo(id).is_some() => {
            Ok(View::Todos(vec![]))
        }
        (_, ans) => ans,
    }
}

#[test]
fn spec_has_teeth() {
    assert_caught("noop", check_with(broken_noop, query));
    assert_caught("permissive", check_with(broken_permissive, query));
    assert_caught("no_idempotency", check_with(broken_no_idempotency, query));
    assert_caught("rejects_all", check_with(broken_rejects_all, query));
    assert_caught("query_leaks", check_with(decide, broken_query_leaks));
    assert_caught("query_empty", check_with(decide, broken_query_empty));
    assert_caught(
        "query_tells_foreign_apart",
        check_with(decide, broken_query_tells_foreign_apart),
    );
}

/// A shell that over-fetches (loads every row, not what `needs` asked for, in the wrong order
/// and repeated) cannot leak or confuse the view: `answer` checks each row again and orders
/// the list itself. Every reachable state, every query, still satisfies the spec.
fn overfetching_shell(s: &State, q: &QueryEnvelope) -> Answer {
    answer(q, &every_row(s))
}

#[test]
fn over_fetching_is_caught_by_the_core() {
    let _stats = assert_holds(check_with(decide, overfetching_shell));
}

// ───────────── Boundaries the small world never reaches ─────────────

#[test]
fn id_space_boundary() {
    let env = Envelope {
        key: KEYS[0],
        request: Request::User(
            Authenticated::assume(USERS[0]),
            UserCmd::Create { title: title() },
        ),
    };
    for next_id in [u32::MAX - 1, u32::MAX] {
        let s = State {
            next_id,
            ..State::default()
        };
        assert_eq!(
            spec::check_step(decide, &s, &env),
            Ok(()),
            "boundary next_id = {next_id}"
        );
    }
}

#[test]
fn sessions_map_tokens_to_users() {
    let mut sessions = Sessions::default();
    sessions.insert(Secret::new("t1".to_owned()), UserId::from_raw(7));
    assert_eq!(
        sessions.authenticate(Some(&Secret::new("t1".to_owned()))),
        Actor::User(Authenticated::assume(UserId::from_raw(7)))
    );
    assert_eq!(
        sessions.authenticate(Some(&Secret::new("nope".to_owned()))),
        Actor::Guest
    );
    assert_eq!(sessions.authenticate(None), Actor::Guest);
}
