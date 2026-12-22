//! Exhaustive, bounded model checking of the specification.
//!
//! The world: 2 users + a guest, 3 todo IDs, 3 idempotency keys per requester, up to 6 steps
//! deep.
//! Every reachable state is visited and every possible request and every possible query is
//! checked in it. Within these bounds this is exhaustive, not random.
//!
//! Two more worlds: two clients whose requests interleave (arrive, then commit) against a store
//! (6 conflicting requests with two keys each, either client may send any of them, 8 steps
//! deep), with its journal restored (F6) and its request log rerun (F7) after the steps, and
//! every real or forged journal entry of a small world against restore.
//!
//! The spec itself is checked too: no property may be vacuous (each one applied at least once in
//! these worlds), and every kind of request and query comes to every kind of outcome the spec
//! does not rule out (`spec::request_ruled_out`, `spec::query_ruled_out`). For that, the main
//! world also runs as a survey with the queries as inputs, and once more from a boundary start
//! the small world cannot reach: a single ID is left, and the guests have used a key for a message
//! the world's guests do not send.

use crate::auth::{Actor, Authenticated, Sessions};
use crate::ledger::{Divergence, Entry, Ledger, Record, Rerun, replay};
use crate::logic::{
    Accepted, Claim, DecideError, Envelope, Event, EventKind, GuestCmd, Request, UserCmd, apply,
    apply_all, decide,
};
use crate::model::{KeyUse, State};
use crate::read::{Query, QueryEnvelope, QueryError, Row, View, answer, query};
use crate::spec::{
    self, Act, Answer, Answered, Ask, Asked, Came, Command, Decide, Outcome, Replay, RerunStep,
    Step, Verdict,
};
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use core::convert::Infallible;
use domain::{IdempotencyKey, Secret, Title, TodoId, Untrusted, UserId};
use testkit::{
    Bounds, Failure, Sighting, Stats, Survey, assert_applied, assert_caught, assert_caught_by,
    assert_covered, assert_holds, assert_surveyed, assert_vacuous, coverage, explore, judged,
    noninterference, reachable, survey,
};

const USERS: [UserId; 2] = [UserId::from_raw(1), UserId::from_raw(2)];
const IDS: [TodoId; 3] = [
    TodoId::from_raw(0),
    TodoId::from_raw(1),
    TodoId::from_raw(2),
];
/// Each requester's keys: keys are per requester, so the same three serve the guests and both
/// users, and one requester's use of a key meets another's use of the same key.
const KEYS: [IdempotencyKey; 3] = [
    IdempotencyKey::from_raw(1),
    IdempotencyKey::from_raw(2),
    IdempotencyKey::from_raw(3),
];
pub(crate) const BOUNDS: Bounds = Bounds {
    max_depth: 6,
    max_states: 400_000,
};

fn title() -> Title {
    Untrusted::new("t".to_owned()).parse().unwrap()
}

fn all_requests() -> Vec<Request> {
    let mut reqs = vec![guest_log()];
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
            reqs.push(Request::User(a(), UserCmd::Reopen { id }));
            reqs.push(Request::User(a(), UserCmd::Delete { id }));
        }
    }
    reqs
}

pub(crate) fn all_envelopes() -> Vec<Envelope> {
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
        |s, env| decided_by(decide, s, env).1,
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

// ───────────── The spec is not vacuous, and every outcome is reached ─────────────
// The same world as a survey: every request and every query is an input (a query changes
// nothing), every property of every step is judged, and each transition records which properties
// applied and what its input came to, with the shortest trace. A second start, with a single ID
// left, reaches what the small world cannot: a create refused for want of an ID.

/// What a request or a query came to: the coverage check's combinations of kinds.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Case {
    /// A kind of request came to a kind of outcome.
    Request(Command, Came),
    /// A kind of query was answered with a kind of answer.
    Query(Asked, Answered),
}

impl Case {
    /// Every combination of the kinds the spec names.
    pub(crate) fn all() -> Vec<Self> {
        let requests = Command::ALL
            .into_iter()
            .flat_map(|c| Came::ALL.map(|o| Self::Request(c, o)));
        let queries = Asked::ALL
            .into_iter()
            .flat_map(|a| Answered::ALL.map(|o| Self::Query(a, o)));
        requests.chain(queries).collect()
    }

    /// The spec's `X…` statement that rules this combination out, if any.
    pub(crate) const fn ruled_out(self) -> Option<&'static str> {
        match self {
            Self::Request(c, o) => spec::request_ruled_out(c, o),
            Self::Query(a, o) => spec::query_ruled_out(a, o),
        }
    }
}

/// Every request (with every key) and every query of the main world, as inputs.
pub(crate) fn all_acts() -> Vec<Act> {
    all_envelopes()
        .into_iter()
        .map(Act::Request)
        .chain(all_queries().into_iter().map(Act::Query))
        .collect()
}

/// What one act shows on `s`: every property of its step judged, and what it came to.
pub(crate) fn look(
    decide: Decide,
    ask: Ask,
    s: &State,
    act: &Act,
) -> Result<Vec<Sighting<Case>>, String> {
    match act {
        Act::Request(env) => {
            let (out, after) = decided_by(decide, s, env);
            let mut seen = judged(&spec::judge_commit(s, env, &out, &after))?;
            let came = Came::of(s, env, &out);
            seen.push(Sighting::Reached(Case::Request(
                Command::of(&env.request),
                came,
            )));
            Ok(seen)
        }
        Act::Query(q) => {
            let ans = ask(s, q);
            let mut seen = judged(&spec::judge_query(s, q, &ans))?;
            let answered = Answered::of(&ans);
            seen.push(Sighting::Reached(Case::Query(
                Asked::of(&q.query),
                answered,
            )));
            Ok(seen)
        }
    }
}

/// What an act does to the state: a request is decided and applied, a query changes nothing.
pub(crate) fn act_on(decide: Decide, s: &State, act: &Act) -> State {
    match act {
        Act::Request(env) => decided_by(decide, s, env).1,
        Act::Query(_) => s.clone(),
    }
}

/// The main world as a survey, from `start`, `depth` steps deep.
fn survey_with(
    decide: Decide,
    ask: Ask,
    start: State,
    depth: usize,
    acts: &[Act],
) -> Result<Survey<Act, Sighting<Case>>, Failure<State, Act>> {
    let bounds = Bounds {
        max_depth: depth,
        ..BOUNDS
    };
    survey(
        start,
        acts,
        bounds,
        |s, act| act_on(decide, s, act),
        |s, act| look(decide, ask, s, act),
    )
}

/// The boundary start: a state the small world cannot reach. A single ID is left (it takes
/// 2^32 − 2 creates), and the guests have used their first key for a message the world's guests do
/// not send, so a guest's request can come to a reused key (the world's guests send one message
/// only: a second one would double the main world). I1 holds in it; exploring from it as well
/// over-approximates what is reachable, which only adds states to check.
pub(crate) fn boundary_start() -> State {
    let other_message = KeyUse {
        claim: Claim::Guest(GuestCmd::Log {
            message: "ho".into(),
        }),
        told: vec![EventKind::Logged {
            actor: None,
            message: "ho".into(),
        }],
    };
    State {
        next_id: u32::MAX - 1,
        used_keys: [((None, KEYS[0]), other_message)].into_iter().collect(),
        ..State::default()
    }
}

/// How deep the boundary world goes: a create takes the last ID, the next one is refused; a guest
/// logs with the used key.
pub(crate) const BOUNDARY_DEPTH: usize = 2;

/// The main world and the boundary world, surveyed with the real implementation.
pub(crate) fn surveyed(acts: &[Act]) -> [Survey<Act, Sighting<Case>>; 2] {
    [
        assert_surveyed(survey_with(
            decide,
            query,
            State::default(),
            BOUNDS.max_depth,
            acts,
        )),
        assert_surveyed(survey_with(
            decide,
            query,
            boundary_start(),
            BOUNDARY_DEPTH,
            acts,
        )),
    ]
}

#[test]
fn no_property_is_vacuous() {
    let [main, boundary] = surveyed(&all_acts());
    let restore = assert_surveyed(survey_restore(replay));
    let envelopes = concurrent_envelopes();
    let concurrent = assert_surveyed(survey_store(
        ledger_store,
        replay,
        rerun_step,
        World::default(),
        &envelopes,
        &any_client_any_envelope(&envelopes),
    ));
    assert_applied(
        main.seen
            .keys()
            .chain(boundary.seen.keys())
            .chain(restore.seen.keys())
            .chain(concurrent.seen.keys()),
    );
}

/// The vacuity check has teeth: in a world shrunk on purpose (no deletes), every property about
/// deleting is reported as never applied.
#[test]
fn vacuity_has_teeth() {
    let no_deletes: Vec<Act> = all_acts()
        .into_iter()
        .filter(
            |act| !matches!(act, Act::Request(env) if Command::of(&env.request) == Command::Delete),
        )
        .collect();
    let [main, boundary] = surveyed(&no_deletes);
    let sightings = || main.seen.keys().chain(boundary.seen.keys());
    assert_vacuous("no deletes", "P5", sightings());
    assert_vacuous("no deletes", "F3", sightings());
    assert_vacuous("no deletes", "U3", sightings());
}

#[test]
fn every_outcome_is_reached_or_ruled_out() {
    let [main, boundary] = surveyed(&all_acts());
    assert_covered(&[&main, &boundary], &Case::all(), |case| case.ruled_out());
}

/// The coverage check has teeth: a world without the boundary start misses an outcome, and an
/// implementation that reaches a ruled-out outcome contradicts its `X…`.
#[test]
fn coverage_has_teeth() {
    let [main, _] = surveyed(&all_acts());
    let found = coverage(&[&main], &Case::all(), |case| case.ruled_out());
    let guest_reused = Case::Request(Command::GuestLog, Came::Refused(DecideError::KeyReused));
    let exhausted = Case::Request(
        Command::Create,
        Came::Refused(DecideError::IdSpaceExhausted),
    );
    assert_eq!(
        found.missing,
        vec![guest_reused, exhausted],
        "only the boundary world reaches them"
    );
    // Refusing a foreign todo as "exhausted" passes every single-run property (it is a leak, see
    // `noninterference_has_teeth`), but it is an outcome X3 rules out.
    let broken = assert_surveyed(survey_with(
        broken_tells_foreign_apart,
        query,
        State::default(),
        BOUNDS.max_depth,
        &all_acts(),
    ));
    let contradicted = coverage(&[&broken], &Case::all(), |case| case.ruled_out()).contradicted;
    let foreign_exhausted = Case::Request(
        Command::Complete,
        Came::Refused(DecideError::IdSpaceExhausted),
    );
    assert!(
        contradicted
            .iter()
            .any(|(case, why, _)| *case == foreign_exhausted && why.starts_with("X3")),
        "X3 contradicted: {contradicted:?}"
    );
}

// ───────────── The spec has teeth ─────────────
// Each broken implementation below must be CAUGHT. If one passes, the spec is too weak.

/// Ignores everything. Satisfies every safety property, must fail progress.
#[expect(
    clippy::unnecessary_wraps,
    reason = "must match the `Decide` signature"
)]
fn broken_noop(_: &State, _: &Envelope) -> Outcome {
    Ok(Accepted::Now(vec![]))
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
            EventKind::Logged {
                actor: me,
                message: message.clone(),
            }
        }
        Request::User(_, UserCmd::Create { title }) => EventKind::Created {
            id: TodoId::from_raw(s.next_id),
            owner: by,
            title: title.clone(),
        },
        Request::User(_, UserCmd::Complete { id }) => EventKind::Completed { id: *id, by },
        Request::User(_, UserCmd::Reopen { id }) => EventKind::Reopened { id: *id, by },
        Request::User(_, UserCmd::Delete { id }) => EventKind::Deleted { id: *id, by },
    };
    let told = vec![event.clone()];
    Ok(Accepted::Now(vec![Event::new(event), key_used(env, told)]))
}

/// The record of `env`'s key, told `told`, as the real `decide` makes it.
fn key_used(env: &Envelope, told: Vec<EventKind>) -> Event {
    Event::new(EventKind::KeyUsed {
        key: env.key,
        claim: Claim::of(&env.request),
        told,
    })
}

/// Correct, except that it forgets idempotency.
fn broken_no_idempotency(s: &State, env: &Envelope) -> Outcome {
    let fresh = State {
        used_keys: alloc::collections::BTreeMap::default(),
        ..s.clone()
    };
    decide(&fresh, env)
}

/// A key table without the requests: a key its requester has used makes any request of theirs a
/// "retry", whatever it asks for (a store keyed by `(actor, key)` alone).
fn broken_reused_key_is_a_retry(s: &State, env: &Envelope) -> Outcome {
    if let Some(first) = s.key_use(env.request.actor(), env.key) {
        return Ok(Accepted::Retry(first.told.clone()));
    }
    decide(s, env)
}

/// Refuses a true retry as a reused key: the first answer was "accepted", the retry's is not.
fn broken_refuses_a_retry(s: &State, env: &Envelope) -> Outcome {
    if s.is_key_used(env.request.actor(), env.key) {
        return Err(DecideError::KeyReused);
    }
    decide(s, env)
}

/// A retry decided again on the state as it is now, instead of repeating the original outcome: a
/// create's retry is told a new ID, a retried complete of a todo deleted since is not found.
fn broken_retry_recomputes(s: &State, env: &Envelope) -> Outcome {
    let actor = env.request.actor();
    let retry = s
        .key_use(actor, env.key)
        .is_some_and(|first| first.claim == Claim::of(&env.request));
    if !retry {
        return decide(s, env);
    }
    let mut forgotten = s.clone();
    forgotten.used_keys.remove(&(actor, env.key));
    decide(&forgotten, env).map(|again| Accepted::Retry(again.told()))
}

/// A retry told nothing of the original outcome: accepted, but a create's retry does not get its
/// ID back (the template's behaviour before F9 required the original outcome).
fn broken_retry_tells_nothing(s: &State, env: &Envelope) -> Outcome {
    match decide(s, env) {
        Ok(Accepted::Retry(_)) => Ok(Accepted::Retry(vec![])),
        other @ (Ok(Accepted::Now(_)) | Err(_)) => other,
    }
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
    assert_caught_by(
        "reused_key_is_a_retry: another request with a used key is taken as a retry",
        "P12",
        check_with(broken_reused_key_is_a_retry, query),
    );
    assert_caught_by(
        "refuses_a_retry: the same request with its key again is refused",
        "F9",
        check_with(broken_refuses_a_retry, query),
    );
    assert_caught_by(
        "retry_recomputes: a retry is decided again instead of told the original outcome",
        "F9",
        check_with(broken_retry_recomputes, query),
    );
    assert_caught_by(
        "retry_tells_nothing: a create's retry is not told its todo",
        "F9",
        check_with(broken_retry_tells_nothing, query),
    );
    assert_caught("rejects_all", check_with(broken_rejects_all, query));
    assert_caught("query_leaks", check_with(decide, broken_query_leaks));
    assert_caught("query_empty", check_with(decide, broken_query_empty));
    assert_caught(
        "query_tells_foreign_apart",
        check_with(decide, broken_query_tells_foreign_apart),
    );
    assert_caught_by(
        "apply_burns_all_ids: the first create leaves no ID for the next one",
        "F10",
        check_steps(|s, env| decided_and_applied_by(broken_apply_burns_all_ids, s, env)),
    );
}

// ───────────── The frame has teeth ─────────────
// Each broken implementation below does what was asked and one thing more that the spec does not
// name. Every P and F property still holds; the command's frame property must catch it.

/// A whole step as an implementation performs it: what it decided, and the state it left.
fn check_steps(
    step: impl Fn(&State, &Envelope) -> (Outcome, State),
) -> Result<Stats, Failure<State, Envelope>> {
    explore(
        State::default(),
        &all_envelopes(),
        BOUNDS,
        |s, env| step(s, env).1,
        |s, env| {
            let (out, after) = step(s, env);
            spec::check_commit(s, env, &out, &after).map_err(Into::into)
        },
    )
}

/// The real `decide`, committed with the given `apply`.
fn decided_and_applied_by(
    apply: fn(State, &Event) -> State,
    s: &State,
    env: &Envelope,
) -> (Outcome, State) {
    let out = decide(s, env);
    let after = out
        .as_ref()
        .map_or(&[][..], Accepted::events)
        .iter()
        .fold(s.clone(), apply);
    (out, after)
}

/// "Complete all": completing a todo also completes the requester's other open todos.
fn broken_completes_siblings(s: &State, env: &Envelope) -> Outcome {
    let out = decide(s, env)?;
    let (Request::User(who, UserCmd::Complete { id }), Accepted::Now(mut events)) =
        (&env.request, out.clone())
    else {
        return Ok(out);
    };
    // The siblings go before the key's record, which tells them too: a consistent decision.
    let _key = events.pop();
    let siblings = s
        .todos
        .iter()
        .filter(|(other, t)| *other != id && t.owner == who.user() && !t.done);
    for (other, _) in siblings {
        events.push(Event::new(EventKind::Completed {
            id: *other,
            by: who.user(),
        }));
    }
    let told = events.iter().map(|e| e.kind().clone()).collect();
    events.push(key_used(env, told));
    Ok(Accepted::Now(events))
}

/// Swallows a refusal: a complete or delete of a foreign or missing todo is "accepted" with
/// nothing but its key, so a retry later is silently a no-op.
fn broken_swallows_refusal(s: &State, env: &Envelope) -> Outcome {
    match decide(s, env) {
        Err(DecideError::NotFound) => Ok(Accepted::Now(vec![key_used(env, vec![])])),
        other @ (Ok(_) | Err(DecideError::IdSpaceExhausted | DecideError::KeyReused)) => other,
    }
}

/// The first create uses up every ID: the counter jumps to its end.
fn broken_apply_burns_all_ids(s: State, e: &Event) -> State {
    let mut s = apply(s, e);
    if let EventKind::Created { .. } = e.kind() {
        s.next_id = u32::MAX;
    }
    s
}

/// Completing marks the title as well as the status ("✓ t").
fn broken_apply_retitles(s: State, e: &Event) -> State {
    let mut s = apply(s, e);
    if let EventKind::Completed { id, .. } = e.kind() {
        if let Some(t) = s.todos.get_mut(id) {
            t.title = Untrusted::new("✓ t".to_owned()).parse().unwrap();
        }
    }
    s
}

/// Reopening marks the title as well as the status ("↺ t").
fn broken_apply_reopen_retitles(s: State, e: &Event) -> State {
    let mut s = apply(s, e);
    if let EventKind::Reopened { id, .. } = e.kind() {
        if let Some(t) = s.todos.get_mut(id) {
            t.title = Untrusted::new("↺ t".to_owned()).parse().unwrap();
        }
    }
    s
}

/// Counts requests in the ID counter: every recorded key also advances `next_id`.
fn broken_apply_counts_requests(s: State, e: &Event) -> State {
    let mut s = apply(s, e);
    if let EventKind::KeyUsed { .. } = e.kind() {
        s.next_id = s.next_id.saturating_add(1);
    }
    s
}

/// A store that writes the key into its table of used keys before deciding, and keeps it when
/// the request is refused.
fn store_keeps_refused_key(s: &State, env: &Envelope) -> (Outcome, State) {
    let (out, mut after) = decided_and_applied_by(apply, s, env);
    if out.is_err() {
        after.used_keys.insert(
            (env.request.actor(), env.key),
            KeyUse {
                claim: Claim::of(&env.request),
                told: vec![],
            },
        );
    }
    (out, after)
}

/// A store that takes an ID from its sequence before deciding, and does not give it back when
/// the request is refused (as a database sequence is not rolled back).
fn store_burns_an_id_on_refusal(s: &State, env: &Envelope) -> (Outcome, State) {
    let (out, mut after) = decided_and_applied_by(apply, s, env);
    if out.is_err() {
        after.next_id = after.next_id.saturating_add(1);
    }
    (out, after)
}

#[test]
fn frame_has_teeth() {
    assert_caught_by(
        "completes_siblings: touches another todo",
        "U2",
        check_with(broken_completes_siblings, query),
    );
    assert_caught_by(
        "apply_retitles: changes another field of the same todo",
        "U2",
        check_steps(|s, env| decided_and_applied_by(broken_apply_retitles, s, env)),
    );
    assert_caught_by(
        "apply_reopen_retitles: a reopen changes another field of the same todo",
        "U6",
        check_steps(|s, env| decided_and_applied_by(broken_apply_reopen_retitles, s, env)),
    );
    assert_caught_by(
        "apply_counts_requests: bumps a counter on a log",
        "U4",
        check_steps(|s, env| decided_and_applied_by(broken_apply_counts_requests, s, env)),
    );
    assert_caught_by(
        "swallows_refusal: records the key of a refused request",
        "U5",
        check_with(broken_swallows_refusal, query),
    );
    assert_caught_by(
        "store_keeps_refused_key: records the key of a rejected request",
        "U5",
        check_steps(store_keeps_refused_key),
    );
    assert_caught_by(
        "store_burns_an_id_on_refusal: bumps a counter on a rejected request",
        "U5",
        check_steps(store_burns_an_id_on_refusal),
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

// ───────────── Noninterference: two runs, one observer ─────────────
// N1 pairs every two reachable states that are the same for an observer (`spec::seen_by`) and
// runs the same acts of the observer in both: every request and query, every request followed by
// a query, and every request followed by a create. N2 runs two worlds side by side: the observer
// acts in both, other users and guests act in both, in one, or in the other. The world adds a
// second title, so other users' todos differ in title too.

const OBSERVERS: [spec::Observer; 3] = [None, Some(USERS[0]), Some(USERS[1])];

/// With two keys per requester at most six requests are accepted, so depth 6 reaches every state
/// of the N1 world (9,536; a seventh step adds none: every change uses up a fresh key).
const NI_BOUNDS: Bounds = Bounds {
    max_depth: 6,
    max_states: 200_000,
};

fn titled(text: &str) -> Title {
    Untrusted::new(text.to_owned()).parse().unwrap()
}

/// Every request of `who` (`None` = a guest) with every key, creates with both titles.
fn requests_of(who: spec::Observer, ids: &[TodoId]) -> Vec<Request> {
    let Some(user) = who else {
        return vec![guest_log()];
    };
    let a = || Authenticated::assume(user);
    let mut reqs = vec![
        Request::User(a(), UserCmd::Create { title: title() }),
        Request::User(a(), UserCmd::Create { title: titled("u") }),
        Request::User(
            a(),
            UserCmd::Log {
                message: "hi".into(),
            },
        ),
    ];
    for id in ids {
        reqs.push(Request::User(a(), UserCmd::Complete { id: *id }));
        reqs.push(Request::User(a(), UserCmd::Reopen { id: *id }));
        reqs.push(Request::User(a(), UserCmd::Delete { id: *id }));
    }
    reqs
}

fn with_keys(requests: &[Request], keys: &[IdempotencyKey]) -> Vec<Envelope> {
    keys.iter()
        .flat_map(|key| {
            requests.iter().map(|request| Envelope {
                key: *key,
                request: request.clone(),
            })
        })
        .collect()
}

fn queries_of(who: spec::Observer, ids: &[TodoId]) -> Vec<QueryEnvelope> {
    let Some(user) = who else {
        return vec![]; // a guest reads nothing (guaranteed by types)
    };
    let reader = || Authenticated::assume(user);
    let mut queries = vec![QueryEnvelope {
        reader: reader(),
        query: Query::MyTodos,
    }];
    for id in ids {
        queries.push(QueryEnvelope {
            reader: reader(),
            query: Query::Todo { id: *id },
        });
    }
    queries
}

/// What `who` does in N1: every request (with every key) and query, and every request followed
/// by a query or by a create (what the next ID says after it). A guest logs, twice.
fn probes_of(who: spec::Observer) -> Vec<Vec<Act>> {
    let requests: Vec<Act> = with_keys(&requests_of(who, &IDS), &KEYS)
        .into_iter()
        .map(Act::Request)
        .collect();
    let queries: Vec<Act> = queries_of(who, &IDS).into_iter().map(Act::Query).collect();
    let create = match who {
        Some(user) => Request::User(
            Authenticated::assume(user),
            UserCmd::Create { title: title() },
        ),
        None => guest_log(),
    };
    let creates: Vec<Act> = with_keys(&[create], &KEYS)
        .into_iter()
        .map(Act::Request)
        .collect();
    let mut probes: Vec<Vec<Act>> = requests
        .iter()
        .chain(&queries)
        .map(|a| vec![a.clone()])
        .collect();
    for first in &requests {
        for then in queries.iter().chain(&creates) {
            probes.push(vec![first.clone(), then.clone()]);
        }
    }
    probes
}

/// Every request of everyone in the N1 world, with two keys per requester: the probes' third
/// key is fresh in every state.
fn ni_envelopes() -> Vec<Envelope> {
    let requests: Vec<Request> = OBSERVERS
        .iter()
        .flat_map(|who| requests_of(*who, &IDS))
        .collect();
    with_keys(&requests, &KEYS[..2])
}

/// An implementation's `decide`, committed with the real `apply`.
pub(crate) fn decided_by(decide: Decide, s: &State, env: &Envelope) -> (Outcome, State) {
    let out = decide(s, env);
    let after = apply_all(s.clone(), out.as_ref().map_or(&[], Accepted::events));
    (out, after)
}

/// The real implementation, as a whole step.
fn real_step(s: &State, env: &Envelope) -> (Outcome, State) {
    decided_by(decide, s, env)
}

/// N1 over every pair of reachable states that are the same for an observer, for every observer.
fn check_noninterference(step: Step, ask: Ask) -> Result<Stats, Failure<State, Envelope>> {
    let worlds = reachable(State::default(), &ni_envelopes(), NI_BOUNDS, |s, env| {
        step(s, env).1
    })?;
    let mut total = Stats {
        states: worlds.len(),
        transitions: 0,
    };
    for observer in OBSERVERS {
        let stats = noninterference(
            &worlds,
            &probes_of(observer),
            |s| spec::seen_by(s, observer),
            |s, acts| spec::told(step, ask, s, acts),
            |left, told_left, right, told_right| {
                spec::check_noninterference(observer, (left, told_left), (right, told_right))
                    .map_err(Into::into)
            },
        )?;
        total.transitions = total.transitions.saturating_add(stats.transitions);
    }
    Ok(total)
}

#[test]
fn what_one_user_is_told_never_depends_on_anothers_data() {
    let stats = assert_holds(check_noninterference(real_step, query));
    #[expect(
        clippy::print_stdout,
        reason = "shows the size of the explored state space"
    )]
    {
        println!(
            "OK: {} reachable states, {} pairs of runs compared",
            stats.states, stats.transitions
        );
    }
}

/// Two runs side by side: N2.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Runs {
    left: State,
    right: State,
    /// What `D…` released was the same in both runs at every step of the observer so far. Then
    /// every earlier step told the observer the same (or the check failed there), so each step is
    /// judged on its own. Once it differed, N2 claims nothing more for these runs.
    comparable: bool,
}

/// One turn of the two runs.
#[derive(Clone, Debug)]
enum Turn {
    /// The observer acts, in both runs.
    Observer(Act),
    /// Someone else acts in both runs.
    Both(Envelope),
    /// Someone else acts in the left run only.
    Left(Envelope),
    /// Someone else acts in the right run only.
    Right(Envelope),
}

const N2_BOUNDS: Bounds = Bounds {
    max_depth: 5,
    max_states: 400_000,
};

/// The N2 world: the first user observes; the second user and the guests act around them.
/// Two todo IDs and two keys per requester.
fn turns() -> Vec<Turn> {
    let ids = [IDS[0], IDS[1]];
    let keys = [KEYS[0], KEYS[1]];
    let me = Some(USERS[0]);
    let mut turns: Vec<Turn> = with_keys(&requests_of(me, &ids), &keys)
        .into_iter()
        .map(|env| Turn::Observer(Act::Request(env)))
        .chain(
            queries_of(me, &ids)
                .into_iter()
                .map(|q| Turn::Observer(Act::Query(q))),
        )
        .collect();
    let others: Vec<Request> = requests_of(Some(USERS[1]), &ids)
        .into_iter()
        .chain(requests_of(None, &ids))
        .collect();
    for env in with_keys(&others, &keys) {
        turns.push(Turn::Both(env.clone()));
        turns.push(Turn::Left(env.clone()));
        turns.push(Turn::Right(env));
    }
    turns
}

fn take_turn(step: Step, runs: &Runs, turn: &Turn) -> Runs {
    let (left, right) = match turn {
        Turn::Observer(Act::Request(env)) | Turn::Both(env) => {
            (step(&runs.left, env).1, step(&runs.right, env).1)
        }
        Turn::Observer(Act::Query(_)) => (runs.left.clone(), runs.right.clone()),
        Turn::Left(env) => (step(&runs.left, env).1, runs.right.clone()),
        Turn::Right(env) => (runs.left.clone(), step(&runs.right, env).1),
    };
    let comparable = match turn {
        Turn::Observer(_) => {
            runs.comparable && spec::released(&runs.left) == spec::released(&runs.right)
        }
        Turn::Both(_) | Turn::Left(_) | Turn::Right(_) => runs.comparable,
    };
    if comparable {
        Runs {
            left,
            right,
            comparable,
        }
    } else {
        // Nothing more to claim: every such pair of runs is one state of the search.
        Runs {
            left: State::default(),
            right: State::default(),
            comparable,
        }
    }
}

fn check_interleavings(step: Step, ask: Ask) -> Result<Stats, Failure<Runs, Turn>> {
    explore(
        Runs {
            left: State::default(),
            right: State::default(),
            comparable: true,
        },
        &turns(),
        N2_BOUNDS,
        |runs, turn| take_turn(step, runs, turn),
        |runs, turn| match turn {
            Turn::Observer(act) if runs.comparable => {
                let acts = core::slice::from_ref(act);
                let (left, right) = (&runs.left, &runs.right);
                let told_left = spec::told(step, ask, left, acts);
                let told_right = spec::told(step, ask, right, acts);
                // The earlier steps released and told the same in both runs, so this step is
                // judged on its own: what D… released at it, and what it told.
                spec::check_interleaving(
                    (&[spec::released(left)], &told_left),
                    (&[spec::released(right)], &told_right),
                )
                .map_err(|name| {
                    format!("{name}: told {told_left:?} in one run, {told_right:?} in the other")
                })
            }
            Turn::Observer(_) | Turn::Both(_) | Turn::Left(_) | Turn::Right(_) => Ok(()),
        },
    )
}

#[test]
fn what_others_do_in_between_never_shows() {
    let stats = assert_holds(check_interleavings(real_step, query));
    #[expect(
        clippy::print_stdout,
        reason = "shows the size of the explored state space"
    )]
    {
        println!(
            "OK: {} pairs of runs, {} turns checked",
            stats.states, stats.transitions
        );
    }
}

// ───────────── Noninterference has teeth ─────────────
// Each broken implementation below satisfies every I/P/F/U property (asserted where it is not
// obvious) and leaks something of another user's data; N1 and N2 must catch it.

/// Tells a foreign todo apart from a missing one: a foreign one is "exhausted", not "not found".
fn broken_tells_foreign_apart(s: &State, env: &Envelope) -> Outcome {
    match (&env.request, decide(s, env)) {
        (
            Request::User(_, UserCmd::Complete { id } | UserCmd::Delete { id }),
            Err(DecideError::NotFound),
        ) if s.todo(*id).is_some() => Err(DecideError::IdSpaceExhausted),
        (_, out) => out,
    }
}

/// The refusal depends on another user's data: a foreign todo that is done is refused differently.
fn broken_refusal_shows_status(s: &State, env: &Envelope) -> Outcome {
    match (&env.request, decide(s, env)) {
        (
            Request::User(_, UserCmd::Complete { id } | UserCmd::Delete { id }),
            Err(DecideError::NotFound),
        ) if s.todo(*id).is_some_and(|t| t.done) => Err(DecideError::IdSpaceExhausted),
        (_, out) => out,
    }
}

/// An ID scheme that counts more than D1 releases: every create skips one number per todo that
/// is done, so the next ID tells how many todos (anyone's) were completed.
fn broken_apply_ids_count_completions(s: State, e: &Event) -> State {
    let done = s.todos.values().filter(|t| t.done).count();
    let mut s = apply(s, e);
    if let EventKind::Created { .. } = e.kind() {
        let skipped = u32::try_from(done).unwrap_or(u32::MAX);
        s.next_id = s.next_id.saturating_add(skipped);
    }
    s
}

/// Idempotency keys shared by everyone: a key another user has used makes a request a "retry".
fn broken_keys_shared(s: &State, env: &Envelope) -> Outcome {
    if let Some((_, first)) = s.used_keys.iter().find(|((_, key), _)| *key == env.key) {
        return Ok(Accepted::Retry(first.told.clone()));
    }
    decide(s, env)
}

/// Reuse checked across requesters: a key someone else used for another request refuses mine as
/// reused.
fn broken_reuse_is_global(s: &State, env: &Envelope) -> Outcome {
    let claim = Claim::of(&env.request);
    let reused = s
        .used_keys
        .iter()
        .any(|((_, key), first)| *key == env.key && first.claim != claim);
    if reused && !s.is_key_used(env.request.actor(), env.key) {
        return Err(DecideError::KeyReused);
    }
    decide(s, env)
}

#[test]
fn noninterference_has_teeth() {
    // These two pass every single-run property: only noninterference sees the leak.
    let _one_run_holds = assert_holds(check_with(broken_tells_foreign_apart, query));
    let _so_does_this = assert_holds(check_with(broken_refusal_shows_status, query));
    // This one skips IDs, which F10 forbids in a single run already; N1 and N2 name the leak.
    assert_caught_by(
        "apply_ids_count_completions: a create skips IDs",
        "F10",
        check_steps(|s, env| decided_and_applied_by(broken_apply_ids_count_completions, s, env)),
    );
    assert_caught_by(
        "tells_foreign_apart: a foreign todo is refused unlike a missing one",
        "N1",
        check_noninterference(
            |s, env| decided_by(broken_tells_foreign_apart, s, env),
            query,
        ),
    );
    assert_caught_by(
        "refusal_shows_status: the refusal depends on a foreign todo's status",
        "N1",
        check_noninterference(
            |s, env| decided_by(broken_refusal_shows_status, s, env),
            query,
        ),
    );
    assert_caught_by(
        "apply_ids_count_completions: the next ID counts completions",
        "N1",
        check_noninterference(
            |s, env| decided_and_applied_by(broken_apply_ids_count_completions, s, env),
            query,
        ),
    );
    // Shared keys break progress too (F1/F4: a fresh key of mine must work); N1 names the leak.
    assert_caught_by(
        "keys_shared: another user's key blocks my request",
        "N1",
        check_noninterference(|s, env| decided_by(broken_keys_shared, s, env), query),
    );
    assert_caught_by(
        "reuse_is_global: another user's use of a key refuses my request",
        "N1",
        check_noninterference(|s, env| decided_by(broken_reuse_is_global, s, env), query),
    );
    assert_caught_by(
        "query_leaks: shows every todo (P7 catches it in one run)",
        "N1",
        check_noninterference(real_step, broken_query_leaks),
    );
    assert_caught_by(
        "tells_foreign_apart, interleaved: another user deletes in between",
        "N2",
        check_interleavings(
            |s, env| decided_by(broken_tells_foreign_apart, s, env),
            query,
        ),
    );
    assert_caught_by(
        "apply_ids_count_completions, interleaved: another user completes in between",
        "N2",
        check_interleavings(
            |s, env| decided_and_applied_by(broken_apply_ids_count_completions, s, env),
            query,
        ),
    );
}

/// D1 is a real flow, not a formality: with it taken out of what an observer may know, the real
/// implementation is caught. A user's new todo's ID tells how many todos others created.
#[test]
fn d1_is_the_only_flow_and_it_is_real() {
    let worlds = reachable(State::default(), &ni_envelopes(), NI_BOUNDS, |s, env| {
        real_step(s, env).1
    });
    let worlds = match worlds {
        Ok(worlds) => worlds,
        Err(failure) => panic!("the N1 world is reachable: {failure:?}"),
    };
    let observer = Some(USERS[0]);
    let without_d1 = |s: &State| spec::Seen {
        released: spec::Released { todos_created: 0 },
        ..spec::seen_by(s, observer)
    };
    assert_caught_by(
        "the real implementation, without D1",
        "N1 without D1",
        noninterference(
            &worlds,
            &probes_of(observer),
            without_d1,
            |s, acts| spec::told(real_step, query, s, acts),
            |_, told_left, _, told_right| {
                if told_left == told_right {
                    Ok(())
                } else {
                    Err("N1 without D1".into())
                }
            },
        ),
    );
}

// ───────────── Concurrency: two requests, interleaved ─────────────
// A request takes two steps at a store: it arrives (a store may decide on it already), and it is
// committed. Two clients send requests at the same time, and every interleaving of their steps is
// explored. Each commit is judged by `spec::check_commit` against the state it lands on, and
// after every step the journal must restore to the state (F6). Whenever nothing is in flight,
// the request log must rerun to the same outcomes and the same state (F7).
//
// Writing a commit's record can fail, as a disk or a log pipe can: the journal entry, or the log
// line after the entry was written. Every commit step comes in three kinds (the record is
// written; the journal write fails; the log write fails), and `spec::judge_record` judges what a
// failed record left (P13, U7).

const CLIENTS: usize = 2;

const CONCURRENT_BOUNDS: Bounds = Bounds {
    max_depth: 8,
    max_states: 400_000,
};

/// A client's request at the store.
#[derive(Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
enum Flight {
    /// Nothing in flight.
    #[default]
    Idle,
    /// Arrived (envelope by index), not committed yet.
    Sent(usize),
    /// Decided on the snapshot of its arrival, not committed yet (only a non-atomic store).
    Decided(usize, Outcome),
    /// Committed, its log line not written yet (only a store that logs after unlocking).
    Unlogged(usize, Outcome),
}

/// The store's ledger, its journal, its request log, and what each client has in flight.
///
/// The model keeps the log as what rerunning it gives (`replayed`), line by line as the store
/// writes them (`spec::rerun_line`, the step of F7). Two logs that rerun to the same state are
/// the same for F7 from then on, so the model need not keep every order of no-op lines apart.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct World {
    ledger: Ledger,
    journal: Vec<Entry>,
    /// Log lines the store wrote in the current step, until [`absorb`] reruns them.
    log: Vec<Record>,
    /// The state the log written so far reruns to, or `None` once a line reran differently.
    replayed: Option<State>,
    flights: [Flight; CLIENTS],
}

impl Default for World {
    fn default() -> Self {
        Self {
            ledger: Ledger::default(),
            journal: Vec::new(),
            log: Vec::new(),
            replayed: Some(State::default()),
            flights: Default::default(),
        }
    }
}

/// Reruns the log lines the store just wrote, in order, onto what the log so far reran to.
fn absorb(mut w: World, rerun: RerunStep) -> World {
    for line in core::mem::take(&mut w.log) {
        w.replayed = w
            .replayed
            .and_then(|state| spec::rerun_line(rerun, state, &line));
    }
    w
}

/// How writing a commit's record goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Write {
    /// The journal entry (if any) and the log line are written.
    Recorded,
    /// The journal entry cannot be written (a request with no entry does not write the journal).
    JournalFails,
    /// The journal entry (if any) is written, the log line cannot be.
    LogFails,
}

/// One step of one client.
#[derive(Clone, Copy, Debug)]
enum Op {
    /// The client's request arrives at the store.
    Send { client: usize, envelope: usize },
    /// The store commits the client's request, writing its record as `write` says.
    Commit { client: usize, write: Write },
    /// The store writes the log line of the client's committed request (only a store that logs
    /// after unlocking; the others write it in the commit step, under the lock).
    Log { client: usize },
}

/// What one commit step did, for the spec to judge: the request, what was decided for it,
/// whether its record was written, and what the client was told (`None`: nothing, unavailable).
/// The states and journals before and after are the worlds around the step.
struct Committed {
    envelope: Envelope,
    outcome: Outcome,
    recorded: bool,
    told: Option<Outcome>,
}

/// A store as the model sees it: one step of one client on a world.
type Store = fn(&World, Op, &[Envelope]) -> (World, Option<Committed>);

/// A record that was not written.
#[derive(Debug)]
struct Unrecorded;

/// How a store writes a commit's record into its journal and its log, as `write` says it goes.
type Recorder = fn(&mut Vec<Entry>, &mut Vec<Record>, &Record, Write) -> Result<(), Unrecorded>;

/// The template shell's record write (`Store` in `server-shell/src/store.rs`): the journal entry
/// first, then the log line. A log line that cannot be written takes the entry back, so a failed
/// record leaves nothing behind.
fn write_ahead(
    journal: &mut Vec<Entry>,
    log: &mut Vec<Record>,
    record: &Record,
    write: Write,
) -> Result<(), Unrecorded> {
    let entry = record.entry();
    if let Some(entry) = &entry {
        if write == Write::JournalFails {
            return Err(Unrecorded);
        }
        journal.push(entry.clone());
    }
    if write == Write::LogFails {
        if entry.is_some() {
            journal.pop();
        }
        return Err(Unrecorded);
    }
    log.push(record.clone());
    Ok(())
}

/// Broken: a log line that cannot be written leaves the journal entry written before it.
fn write_ahead_keeps_the_entry(
    journal: &mut Vec<Entry>,
    log: &mut Vec<Record>,
    record: &Record,
    write: Write,
) -> Result<(), Unrecorded> {
    if write == Write::LogFails {
        journal.extend(record.entry());
        return Err(Unrecorded);
    }
    write_ahead(journal, log, record, write)
}

/// Commits `envelope` through the real ledger in one `transact`, its record written by
/// `recorder`. The client is told the outcome `commit` returns: only once the record is written.
fn commit_through_ledger(
    next: &mut World,
    envelope: &Envelope,
    recorder: Recorder,
    write: Write,
) -> Result<Outcome, Unrecorded> {
    let (journal, log) = (&mut next.journal, &mut next.log);
    next.ledger.transact(|tx| {
        let decision = tx.decide(envelope);
        tx.commit(decision, |record| recorder(journal, log, record, write))
    })
}

/// The arrival of a request: it only queues the envelope.
fn arrive(w: &World, client: usize, envelope: usize) -> (World, Option<Committed>) {
    let mut next = w.clone();
    if next.flights[client] == Flight::Idle {
        next.flights[client] = Flight::Sent(envelope);
    }
    (next, None)
}

/// The real ledger, as the template's shell uses it, with its record written by `recorder`.
/// `decide` and `commit` happen in one `transact`, whose `Decision` cannot leave it (trybuild
/// cases): no commit of another request can come in between, so a request is decided on the
/// state its commit lands on. The record (journal entry and log line) is written in the commit,
/// before the events are applied, while the store is still locked, so the log order is the
/// commit order. Arrival only queues the envelope.
fn ledger_store_with(
    recorder: Recorder,
    w: &World,
    op: Op,
    envelopes: &[Envelope],
) -> (World, Option<Committed>) {
    match op {
        Op::Send { client, envelope } => arrive(w, client, envelope),
        Op::Commit { client, write } => {
            let mut next = w.clone();
            let Flight::Sent(index) = next.flights[client] else {
                return (next, None);
            };
            let envelope = envelopes[index].clone();
            let outcome = decide(&next.ledger.state, &envelope);
            let told = commit_through_ledger(&mut next, &envelope, recorder, write).ok();
            next.flights[client] = Flight::Idle;
            let done = Committed {
                envelope,
                outcome,
                recorded: told.is_some(),
                told,
            };
            (next, Some(done))
        }
        Op::Log { .. } => (w.clone(), None),
    }
}

/// The real ledger with the template shell's record write.
fn ledger_store(w: &World, op: Op, envelopes: &[Envelope]) -> (World, Option<Committed>) {
    ledger_store_with(write_ahead, w, op, envelopes)
}

/// Broken: the real ledger, but a failed log line leaves its journal entry in the journal.
fn store_keeps_unrecorded_entry(
    w: &World,
    op: Op,
    envelopes: &[Envelope],
) -> (World, Option<Committed>) {
    ledger_store_with(write_ahead_keeps_the_entry, w, op, envelopes)
}

/// The request client `client` has in flight, if any.
fn in_flight(w: &World, client: usize, envelopes: &[Envelope]) -> Option<Envelope> {
    match w.flights[client] {
        Flight::Sent(index) => envelopes.get(index).cloned(),
        Flight::Idle | Flight::Decided(..) | Flight::Unlogged(..) => None,
    }
}

/// Broken: applies a decision before writing its record, and leaves it applied when the record
/// cannot be written (a shell that changes its state, then writes the journal and the log). The
/// ledger's commit rules this out; the spec must catch it anyway.
fn store_applies_before_recording(
    w: &World,
    op: Op,
    envelopes: &[Envelope],
) -> (World, Option<Committed>) {
    let Op::Commit { client, write } = op else {
        return ledger_store(w, op, envelopes);
    };
    let Some(envelope) = in_flight(w, client, envelopes) else {
        return (w.clone(), None);
    };
    if write == Write::Recorded {
        return ledger_store(w, op, envelopes);
    }
    let mut next = w.clone();
    let outcome = decide(&next.ledger.state, &envelope);
    next.ledger.state = decided_by(decide, &next.ledger.state, &envelope).1;
    next.flights[client] = Flight::Idle;
    let done = Committed {
        envelope,
        outcome,
        recorded: false,
        told: None,
    };
    (next, Some(done))
}

/// Broken: when the record cannot be written, nothing is applied, but the client is told the
/// decided outcome anyway (a shell that answers from the decision instead of the commit).
fn store_answers_after_failed_record(
    w: &World,
    op: Op,
    envelopes: &[Envelope],
) -> (World, Option<Committed>) {
    let (next, done) = ledger_store(w, op, envelopes);
    let done = done.map(|c| {
        if c.recorded {
            c
        } else {
            Committed {
                told: Some(c.outcome.clone()),
                ..c
            }
        }
    });
    (next, done)
}

/// Broken: commits through the real ledger, but writes the log line in a later step, after the
/// lock is released (a shell that logs after `drop(store)`). Every commit is correct; the log of
/// two racing requests can come out in the other order.
fn store_logs_after_unlock(
    w: &World,
    op: Op,
    envelopes: &[Envelope],
) -> (World, Option<Committed>) {
    let mut next = w.clone();
    match op {
        Op::Send { client, envelope } => arrive(w, client, envelope),
        Op::Commit {
            client,
            write: Write::Recorded,
        } => {
            let Flight::Sent(index) = next.flights[client] else {
                return (next, None);
            };
            let envelope = envelopes[index].clone();
            let journal = &mut next.journal;
            let committed = next.ledger.transact(|tx| {
                let decision = tx.decide(&envelope);
                tx.commit(decision, |record| {
                    journal.extend(record.entry());
                    Ok::<(), Infallible>(())
                })
            });
            let outcome = match committed {
                Ok(outcome) => outcome,
                Err(never) => match never {},
            };
            next.flights[client] = Flight::Unlogged(index, outcome.clone());
            let done = Committed {
                envelope,
                outcome: outcome.clone(),
                recorded: true,
                told: Some(outcome),
            };
            (next, Some(done))
        }
        Op::Commit { .. } => (next, None),
        Op::Log { client } => {
            if let Flight::Unlogged(index, outcome) = core::mem::take(&mut next.flights[client]) {
                next.log.push(Record::of(&envelopes[index], &outcome));
                (next, None)
            } else {
                (w.clone(), None)
            }
        }
    }
}

/// Broken: decides when a request arrives, on the snapshot of that moment, and commits that
/// decision later onto whatever the state is by then. A shell that locks to decide, unlocks, and
/// locks again to write. The ledger's types rule this out; the spec must catch it anyway.
fn non_atomic_store(w: &World, op: Op, envelopes: &[Envelope]) -> (World, Option<Committed>) {
    let mut next = w.clone();
    match op {
        Op::Send { client, envelope } => {
            if next.flights[client] == Flight::Idle {
                let outcome = decide(&next.ledger.state, &envelopes[envelope]);
                next.flights[client] = Flight::Decided(envelope, outcome);
            }
            (next, None)
        }
        Op::Commit {
            client,
            write: Write::Recorded,
        } => {
            let Flight::Decided(index, outcome) = core::mem::take(&mut next.flights[client]) else {
                return (w.clone(), None);
            };
            let envelope = envelopes[index].clone();
            let record = Record::of(&envelope, &outcome);
            next.journal.extend(record.entry());
            next.log.push(record);
            if let Ok(accepted) = &outcome {
                next.ledger.state = apply_all(next.ledger.state.clone(), accepted.events());
            }
            let done = Committed {
                envelope,
                outcome: outcome.clone(),
                recorded: true,
                told: Some(outcome),
            };
            (next, Some(done))
        }
        Op::Commit { .. } | Op::Log { .. } => (w.clone(), None),
    }
}

const WRITES: [Write; 3] = [Write::Recorded, Write::JournalFails, Write::LogFails];

/// Every client can send every envelope, so duplicates (a request and its retry) race too; every
/// commit's record may be written or fail.
fn any_client_any_envelope(envelopes: &[Envelope]) -> Vec<Op> {
    let mut ops = Vec::new();
    for client in 0..CLIENTS {
        for envelope in 0..envelopes.len() {
            ops.push(Op::Send { client, envelope });
        }
        ops.extend(WRITES.map(|write| Op::Commit { client, write }));
    }
    ops
}

/// Client `i` sends only envelope `i`: two different requests race, no duplicates, every record
/// written.
fn one_envelope_each() -> Vec<Op> {
    (0..CLIENTS)
        .flat_map(|client| {
            [
                Op::Send {
                    client,
                    envelope: client,
                },
                Op::Commit {
                    client,
                    write: Write::Recorded,
                },
            ]
        })
        .collect()
}

/// The same ops, and a log step for every client (for a store that logs after unlocking).
fn with_log_steps(mut ops: Vec<Op>) -> Vec<Op> {
    ops.extend((0..CLIENTS).map(|client| Op::Log { client }));
    ops
}

/// The real rerun: a ledger on `s`, given up for rerunning, and the request committed on it
/// through `Rerun::command`, as the shell's `replay` does.
fn rerun_step(s: State, key: IdempotencyKey, claim: &Claim) -> (State, Outcome) {
    let mut rerun: Rerun = Ledger { state: s }.rerun();
    let outcome = match rerun.command(key, claim, |_| Ok::<(), Infallible>(())) {
        Ok(outcome) => outcome,
        Err(never) => match never {},
    };
    (rerun.ledger.state, outcome)
}

/// Broken: a replay tool that treats idempotency keys as noise and gives every line a fresh
/// one. A retry in the log is then carried out again.
fn broken_rerun_fresh_keys(s: State, _: IdempotencyKey, claim: &Claim) -> (State, Outcome) {
    let used = u128::try_from(s.used_keys.len()).unwrap();
    let fresh = IdempotencyKey::from_raw(u128::MAX.saturating_sub(used));
    rerun_step(s, fresh, claim)
}

fn check_store(
    store: Store,
    replay: Replay,
    rerun: RerunStep,
    initial: World,
    envelopes: &[Envelope],
    ops: &[Op],
) -> Result<Stats, Failure<World, Op>> {
    survey_store(store, replay, rerun, initial, envelopes, ops).map(|survey| survey.stats)
}

/// The concurrency world as a survey: every commit step judged by `spec::judge_record` and, when
/// its record was written, by `spec::judge_commit`; F6 after every step, F7 whenever nothing is in
/// flight; records which properties applied.
fn survey_store(
    store: Store,
    replay: Replay,
    rerun: RerunStep,
    initial: World,
    envelopes: &[Envelope],
    ops: &[Op],
) -> Result<Survey<Op, Sighting<Case>>, Failure<World, Op>> {
    survey(
        initial,
        ops,
        CONCURRENT_BOUNDS,
        |w, op| absorb(store(w, *op, envelopes).0, rerun),
        |w, op| {
            let (next, committed) = store(w, *op, envelopes);
            let mut verdicts = Vec::new();
            if let Some(c) = committed {
                let (before, after) = (&w.ledger.state, &next.ledger.state);
                verdicts.extend(spec::judge_record(
                    c.recorded,
                    c.told.as_ref(),
                    (before, &w.journal),
                    (after, &next.journal),
                ));
                if c.recorded {
                    verdicts.extend(spec::judge_commit(before, &c.envelope, &c.outcome, after));
                }
            }
            verdicts.push((
                spec::journal_restores(replay, &next.journal, &next.ledger.state),
                "F6 journal_restores",
            ));
            let next = absorb(next, rerun);
            let quiet = next.flights.iter().all(|f| *f == Flight::Idle);
            verdicts.push((
                Verdict::when(quiet, next.replayed.as_ref() == Some(&next.ledger.state)),
                "F7 log_replays",
            ));
            judged(&verdicts)
        },
    )
}

fn envelope(key: usize, request: Request) -> Envelope {
    Envelope {
        key: KEYS[key],
        request,
    }
}

fn create(user: usize) -> Request {
    Request::User(
        Authenticated::assume(USERS[user]),
        UserCmd::Create { title: title() },
    )
}

fn complete(user: usize, id: usize) -> Request {
    Request::User(
        Authenticated::assume(USERS[user]),
        UserCmd::Complete { id: IDS[id] },
    )
}

fn delete(user: usize, id: usize) -> Request {
    Request::User(
        Authenticated::assume(USERS[user]),
        UserCmd::Delete { id: IDS[id] },
    )
}

fn guest_log() -> Request {
    Request::Guest(GuestCmd::Log {
        message: "hi".into(),
    })
}

/// Conflicting requests (two creates, complete against delete, a foreign delete) and duplicates
/// (both clients can send the same envelope: a request and its retry). Each request comes with
/// two of the three keys, so one user can create, complete and delete, and two requests of one
/// user can share a key.
fn concurrent_envelopes() -> Vec<Envelope> {
    let requests = [
        create(0),
        create(1),
        complete(0, 0),
        delete(0, 0),
        delete(1, 0),
        guest_log(),
    ];
    requests
        .iter()
        .enumerate()
        .flat_map(|(i, r)| [i % 3, i.saturating_add(1) % 3].map(|key| envelope(key, r.clone())))
        .collect()
}

/// The world after committing `envelopes` one after another through the real ledger.
fn world_after(envelopes: &[Envelope]) -> World {
    (0..envelopes.len()).fold(World::default(), |w, index| {
        let sent = ledger_store(
            &w,
            Op::Send {
                client: 0,
                envelope: index,
            },
            envelopes,
        )
        .0;
        absorb(
            ledger_store(
                &sent,
                Op::Commit {
                    client: 0,
                    write: Write::Recorded,
                },
                envelopes,
            )
            .0,
            rerun_step,
        )
    })
}

#[test]
fn concurrent_requests_through_the_ledger_satisfy_the_spec() {
    let envelopes = concurrent_envelopes();
    let stats = assert_holds(check_store(
        ledger_store,
        replay,
        rerun_step,
        World::default(),
        &envelopes,
        &any_client_any_envelope(&envelopes),
    ));
    #[expect(
        clippy::print_stdout,
        reason = "shows the size of the explored state space"
    )]
    {
        println!(
            "OK: {} interleaved worlds, {} steps checked",
            stats.states, stats.transitions
        );
    }
}

#[test]
fn a_non_atomic_store_is_caught() {
    // Lost update: two creates decided on the same snapshot get the same ID, and the second
    // commit overwrites the first todo.
    assert_caught_by(
        "non_atomic: lost update",
        "P4",
        check_store(
            non_atomic_store,
            replay,
            rerun_step,
            World::default(),
            &[envelope(0, create(0)), envelope(1, create(1))],
            &one_envelope_each(),
        ),
    );
    // Double use of an idempotency key: a request and its retry, both decided before either
    // committed, are both carried out.
    assert_caught_by(
        "non_atomic: key used twice",
        "P8",
        check_store(
            non_atomic_store,
            replay,
            rerun_step,
            World::default(),
            &[envelope(0, guest_log())],
            &any_client_any_envelope(&[envelope(0, guest_log())]),
        ),
    );
    // Check, then act on a changed state: a complete decided while the todo existed, committed
    // after a delete.
    let with_todo = [envelope(0, create(0))];
    assert_caught_by(
        "non_atomic: complete after delete",
        "P3",
        check_store(
            non_atomic_store,
            replay,
            rerun_step,
            world_after(&with_todo),
            &[envelope(1, complete(0, 0)), envelope(2, delete(0, 0))],
            &one_envelope_each(),
        ),
    );
}

// ───────────── Write-ahead: nothing counts before it is recorded ─────────────

#[test]
fn nothing_counts_before_it_is_recorded() {
    let envelopes = concurrent_envelopes();
    let ops = any_client_any_envelope(&envelopes);
    let check = |store: Store| {
        check_store(
            store,
            replay,
            rerun_step,
            World::default(),
            &envelopes,
            &ops,
        )
    };
    // The record fails, and what was applied before it stays: a todo nobody was told of, and
    // that a restart loses (F6 too).
    assert_caught_by(
        "applies_before_recording",
        "P13",
        check(store_applies_before_recording),
    );
    // The record fails, nothing is applied, and the client is told the outcome anyway: it
    // believes in a todo that does not exist.
    assert_caught_by(
        "answers_after_failed_record",
        "P13",
        check(store_answers_after_failed_record),
    );
    // The log line fails after the journal entry was written, and the entry stays: the request
    // did not happen here, but it would after a restart (and its retry would be journaled twice).
    assert_caught_by(
        "keeps_unrecorded_entry",
        "U7",
        check(store_keeps_unrecorded_entry),
    );
}

// ───────────── Replay: the request log reruns ─────────────

#[test]
fn a_log_written_after_unlocking_is_caught() {
    // Every commit is correct and the journal restores, but two creates race: the second to
    // commit writes its log line first, so rerunning the log gives the IDs the other way round.
    let creates = [envelope(0, create(0)), envelope(1, create(1))];
    assert_caught_by(
        "logs_after_unlock",
        "F7",
        check_store(
            store_logs_after_unlock,
            replay,
            rerun_step,
            World::default(),
            &creates,
            &with_log_steps(one_envelope_each()),
        ),
    );
    // A rerun that does not use the logged key carries out a logged retry again.
    let envelopes = concurrent_envelopes();
    assert_caught_by(
        "rerun_fresh_keys",
        "F7",
        check_store(
            ledger_store,
            replay,
            broken_rerun_fresh_keys,
            World::default(),
            &envelopes,
            &any_client_any_envelope(&envelopes),
        ),
    );
}

/// The whole log of a run, as F7 states it: a create, its retry, a foreign delete (refused), a
/// guest's log. It reruns; with one outcome changed, or two lines swapped, it does not.
#[test]
fn a_whole_log_replays_and_a_changed_one_does_not() {
    let envelopes = [
        envelope(0, create(0)),
        envelope(0, create(0)),
        envelope(1, delete(1, 0)),
        envelope(2, guest_log()),
        envelope(1, create(1)),
    ];
    let mut world = World::default();
    let mut log = Vec::new();
    for index in 0..envelopes.len() {
        let sent = ledger_store(
            &world,
            Op::Send {
                client: 0,
                envelope: index,
            },
            &envelopes,
        )
        .0;
        world = ledger_store(
            &sent,
            Op::Commit {
                client: 0,
                write: Write::Recorded,
            },
            &envelopes,
        )
        .0;
        log.append(&mut world.log);
    }
    let state = &world.ledger.state;
    let replays = |lines: &[Record]| spec::log_replays(rerun_step, lines, state);
    assert_eq!(replays(&log), Verdict::Holds, "the log reruns");
    let mut changed = log.clone();
    changed[2].outcome = Ok(Accepted::Now(vec![]));
    assert!(replays(&changed).is_violated(), "a changed outcome");
    let mut swapped = log.clone();
    swapped.swap(0, 4);
    assert!(
        replays(&swapped).is_violated(),
        "two lines in another order"
    );
    assert!(replays(&log[..4]).is_violated(), "a line missing");
}

/// A rerun answers every read as the ledger does, in every reachable state of the small world.
#[test]
fn a_rerun_reads_like_the_ledger() {
    let shallow = Bounds {
        max_depth: 3,
        ..BOUNDS
    };
    let worlds = reachable(State::default(), &all_envelopes(), shallow, |s, env| {
        decided_by(decide, s, env).1
    })
    .unwrap();
    for world in worlds {
        let rerun = Ledger {
            state: world.state.clone(),
        }
        .rerun();
        for q in all_queries() {
            assert_eq!(
                rerun.query(q.reader.user(), q.query),
                query(&world.state, &q),
                "{q:?} in {:?}",
                world.state
            );
        }
    }
}

// ───────────── Restore: real and forged journal entries ─────────────
// Every entry a storage could hold in the small world: every claim, with the events it should
// have and with events it should not (another owner, another ID, another key, no key, nothing).
// Each one is offered to restore in every state restore can reach; whatever restore accepts is
// judged by `spec::check_replay` (P11 and every property of a commit).

const RESTORE_BOUNDS: Bounds = Bounds {
    max_depth: 6,
    max_states: 200_000,
};

fn all_entries() -> Vec<Entry> {
    let ids = [IDS[0], IDS[1]];
    let keys = [KEYS[0], KEYS[1]];
    let hi = || -> String { "hi".into() };
    let mut claims = vec![Claim::Guest(GuestCmd::Log { message: hi() })];
    for u in USERS {
        claims.push(Claim::User(u, UserCmd::Create { title: title() }));
        claims.push(Claim::User(u, UserCmd::Log { message: hi() }));
        for id in ids {
            claims.push(Claim::User(u, UserCmd::Complete { id }));
            claims.push(Claim::User(u, UserCmd::Reopen { id }));
            claims.push(Claim::User(u, UserCmd::Delete { id }));
        }
    }
    let mut domain = vec![
        None,
        Some(EventKind::Logged {
            actor: None,
            message: hi(),
        }),
    ];
    for u in USERS {
        domain.push(Some(EventKind::Logged {
            actor: Some(u),
            message: hi(),
        }));
        for id in ids {
            domain.push(Some(EventKind::Created {
                id,
                owner: u,
                title: title(),
            }));
            domain.push(Some(EventKind::Completed { id, by: u }));
            domain.push(Some(EventKind::Reopened { id, by: u }));
            domain.push(Some(EventKind::Deleted { id, by: u }));
        }
    }
    // A key recorded for the claim itself, and forged: for a request of every requester (a log),
    // so for someone else and, for most claims, for another request of the same requester.
    let logs = [
        Claim::Guest(GuestCmd::Log { message: hi() }),
        Claim::User(USERS[0], UserCmd::Log { message: hi() }),
        Claim::User(USERS[1], UserCmd::Log { message: hi() }),
    ];
    let mut entries = Vec::new();
    for key in keys {
        for claim in &claims {
            let mut recorded = vec![claim.clone()];
            recorded.extend(logs.iter().filter(|log| *log != claim).cloned());
            let mut stored: Vec<Vec<EventKind>> = vec![vec![]];
            for used in keys {
                for for_claim in &recorded {
                    for d in &domain {
                        stored.push(
                            d.iter()
                                .cloned()
                                .chain([EventKind::KeyUsed {
                                    key: used,
                                    claim: for_claim.clone(),
                                    told: d.iter().cloned().collect(),
                                }])
                                .collect(),
                        );
                    }
                }
            }
            for events in stored {
                entries.push(Entry {
                    key,
                    claim: claim.clone(),
                    events,
                });
            }
        }
    }
    entries
}

fn check_restore(replay: Replay) -> Result<Stats, Failure<State, Entry>> {
    survey_restore(replay).map(|survey| survey.stats)
}

/// The restore world as a survey: every entry judged by `spec::judge_replay`.
fn survey_restore(replay: Replay) -> Result<Survey<Entry, Sighting<Case>>, Failure<State, Entry>> {
    survey(
        State::default(),
        &all_entries(),
        RESTORE_BOUNDS,
        |s, e| replay(s.clone(), e).unwrap_or_else(|_| s.clone()),
        |s, e| judged(&spec::judge_replay(replay, s, e)),
    )
}

/// Broken: trusts the storage and applies whatever an entry stores.
#[expect(
    clippy::unnecessary_wraps,
    reason = "must match the `Replay` signature"
)]
fn broken_replay_trusts_storage(s: State, entry: &Entry) -> Result<State, Divergence> {
    let events: Vec<Event> = entry.events.iter().cloned().map(Event::new).collect();
    Ok(apply_all(s, &events))
}

/// Broken: decides the claim again but applies its own decision, whatever the entry stores. The
/// restored state is valid, but it is not what the journal says happened.
fn broken_replay_ignores_stored(s: State, entry: &Entry) -> Result<State, Divergence> {
    match decide(&s, &entry.envelope()) {
        Ok(Accepted::Now(events)) => Ok(apply_all(s, &events)),
        Ok(Accepted::Retry(_)) => Err(Divergence::Retry),
        Err(e) => Err(Divergence::Rejected(e)),
    }
}

/// Broken: refuses every journal. Never restores anything wrong, never restores anything.
fn broken_replay_rejects_all(_: State, _: &Entry) -> Result<State, Divergence> {
    Err(Divergence::OtherEvents)
}

#[test]
fn restore_accepts_only_what_the_core_decides() {
    let stats = assert_holds(check_restore(replay));
    #[expect(
        clippy::print_stdout,
        reason = "shows the size of the explored state space"
    )]
    {
        println!(
            "OK: {} restored states, {} stored entries offered",
            stats.states, stats.transitions
        );
    }
}

#[test]
fn restore_has_teeth() {
    assert_caught(
        "replay_trusts_storage",
        check_restore(broken_replay_trusts_storage),
    );
    assert_caught_by(
        "replay_ignores_stored",
        "P11",
        check_restore(broken_replay_ignores_stored),
    );
    assert_caught_by(
        "replay_rejects_all",
        "F6",
        check_store(
            ledger_store,
            broken_replay_rejects_all,
            rerun_step,
            World::default(),
            &concurrent_envelopes(),
            &any_client_any_envelope(&concurrent_envelopes()),
        ),
    );
}

#[test]
fn restore_names_the_first_divergent_entry() {
    let journal = world_after(&[envelope(0, create(0)), envelope(1, guest_log())]).journal;
    assert!(
        Ledger::restore(journal.clone()).is_ok(),
        "the real journal restores"
    );
    let mut forged = journal.clone();
    forged.push(journal[0].clone()); // the same entry again: a retry is never journaled
    assert_eq!(
        Ledger::restore(forged).map(|_| ()),
        Err(crate::ledger::RestoreError {
            entry: 2,
            divergence: Divergence::Retry,
        })
    );
    let mut foreign = journal;
    foreign.push(Entry {
        key: KEYS[2],
        claim: Claim::User(USERS[1], UserCmd::Delete { id: IDS[0] }),
        events: vec![
            EventKind::Deleted {
                id: IDS[0],
                by: USERS[1],
            },
            EventKind::KeyUsed {
                key: KEYS[2],
                claim: Claim::User(USERS[1], UserCmd::Delete { id: IDS[0] }),
                told: vec![EventKind::Deleted {
                    id: IDS[0],
                    by: USERS[1],
                }],
            },
        ],
    });
    assert_eq!(
        Ledger::restore(foreign).map(|_| ()),
        Err(crate::ledger::RestoreError {
            entry: 2,
            divergence: Divergence::Rejected(DecideError::NotFound),
        })
    );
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
