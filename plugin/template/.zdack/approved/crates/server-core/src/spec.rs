//! # THE SPECIFICATION
//!
//! The only file a human has to read and approve. Everything else may be written by an
//! AI, as long as it satisfies these properties. Changing this file requires the user's
//! explicit approval (enforced by the zdack hooks).
//!
//! * `I…` invariants – hold in every reachable state
//! * `P…` safety     – nothing bad happens
//! * `F…` progress   – the intended thing actually happens
//! * `U…` frame      – nothing changes that the step does not name ("unchanged")
//! * `N…` noninterference – what one user is told never depends on what they may not see
//! * `D…` declassified – the flows to other users that are allowed, each named in plain words
//!
//! I/P/F/U judge one run; `N…` judge two runs at once. A rule like "a view contains only the
//! reader's todos" (P7) holds in every state and still lets other people's data through indirectly
//! (an error that tells a foreign todo from a missing one, an ID that counts other users'
//! actions, a key another user can use up). The `N…` properties compare what an observer is told
//! in two worlds that differ only in what the observer may not see. Every flow that remains is a
//! `D…` declassification (in [`Released`]), and the `N…` properties allow exactly those.
//!
//! Safety alone is not enough: a server that ignores every request satisfies all `P…`.
//! The "spec has teeth" test in `model_check.rs` proves that the `F…` properties rule
//! such implementations out. And `P…`/`F…` alone say what must happen, not what must not
//! happen besides: the `U…` properties name, for every command, the places in the state it may
//! change ([`footprint`]); everything else stays exactly as it was ([`changes_only`]).
//!
//! Writes are judged by `check_step`, reads by `check_query`. That a read changes nothing is
//! guaranteed by types: `query` takes `&State` and returns a view, no events. So reads need no
//! frame property.
//!
//! Atomicity: every commit is judged by `check_commit` against the state it lands on, which
//! need not be the state its decision was made on if a store lets other commits in between.
//! The model checker runs two concurrent requests as interleaved steps (decide, then commit)
//! through the real ledger and through a deliberately non-atomic store; the same P and F
//! properties catch the second's lost updates and double use of an idempotency key.
//!
//! Restore: a journal entry is judged by `check_replay` (P11) like a commit, and the journal of
//! every commit must restore to the current state (F6).
//!
//! Replay: the request log records every request that reached the core, accepted or not, in
//! commit order. Rerunning it from the initial state must give every request the outcome the log
//! records and end in the current state (F7). So the log order is the commit order, and what a
//! log line records of a request (its key and its claim) is everything `decide` depends on.
//!
//! Write-ahead: a decision is only data until it is committed, and a commit counts only once its
//! [`Record`] (the request's log line and, for a request carried out now, its journal entry) is
//! written. A store whose record write can fail is judged by `judge_record`: a request whose
//! record failed is neither applied nor answered (P13), and leaves the state and the journal
//! exactly as they were (U7), so its retry is decided afresh. F6 and F7 hold through such failures.
//!
//! Idempotency: a key exists so that a request whose answer was lost can be sent again safely. A
//! retry (the same request of the same requester with the same key) is told exactly what the
//! first one was told, whatever happened since (F9), and is never carried out again (P8).
//!
//! Validation: green checks show that the code meets the spec, not that the spec says what you
//! mean. Three machine aids look at the spec itself:
//!
//! * Every property returns a [`Verdict`]: `Holds`, `Violated`, or `NotApplicable` when its
//!   premise does not hold ("if the owner completes their todo, …" on a step that completes
//!   nothing). A property that never applied in the explored world is *vacuous*: always true,
//!   never checked. The model checker fails on it, by name.
//! * Every kind of request and query comes to every kind of outcome ([`Command`] × [`Came`],
//!   [`Asked`] × [`Answered`]) somewhere in the explored world, unless an `X…` statement
//!   ([`request_ruled_out`], [`query_ruled_out`]) says why it cannot. The model checker confirms
//!   every `X…` and fails on a combination that is neither reached nor ruled out.
//! * The catalogue (`cargo test --release -p server-core catalogue -- --nocapture`) prints the
//!   shortest trace to every outcome, and behaviour the spec allows that may not be intended, as
//!   yes/no questions. Each answer becomes a property, a `D…`, or a note in [`INTENDED`].

pub use crate::ledger::Record;
use crate::ledger::{Divergence, Entry};
use crate::logic::{
    Accepted, Claim, DecideError, Envelope, Event, EventKind, GuestCmd, Request, UserCmd, apply_all,
};
use crate::model::State;
use crate::read::{Query, QueryEnvelope, QueryError, TodoView, View};
use alloc::vec;
use alloc::vec::Vec;
pub use domain::Verdict;
use domain::{IdempotencyKey, Title, TodoId, UserId, first_violated};

/// The result of `decide`.
pub use crate::logic::Outcome;

/// The shape of a `decide` function. The spec can judge any implementation,
/// including deliberately broken ones (see the teeth test).
pub type Decide = fn(&State, &Envelope) -> Outcome;

/// The shape of restoring one journal entry onto a state: the state after, or why the entry
/// is refused. So the spec can judge broken restores too.
pub type Replay = fn(State, &Entry) -> Result<State, Divergence>;

/// The shape of rerunning one logged request on a state: its claim, with its key, decided and
/// committed again. It sees what the log records of the input, never the logged outcome.
pub type RerunStep = fn(State, IdempotencyKey, &Claim) -> (State, Outcome);

// A request as the request log records it is its [`Record`]: its key, its claim (who asked for
// what, without the proof of login) and what the core decided, as plain data.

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

/// The events a step commits: none for a refusal or a retry.
fn committed(out: &Outcome) -> &[Event] {
    out.as_ref().map_or(&[], Accepted::events)
}

/// The events a step commits, without the record of its key.
fn domain_events(out: &Outcome) -> impl Iterator<Item = &EventKind> {
    committed(out)
        .iter()
        .map(Event::kind)
        .filter(|e| !matches!(e, EventKind::KeyUsed { .. }))
}

fn actor_of(req: &Request) -> Option<UserId> {
    match req {
        Request::Guest(_) => None,
        Request::User(a, _) => Some(a.user()),
    }
}

/// Whether the requester of `env` has used its key before. Keys are per requester: the same key
/// from someone else is another key.
fn key_used(s: &State, env: &Envelope) -> bool {
    s.is_key_used(actor_of(&env.request), env.key)
}

/// What the request `env` repeats was told, if `env` is a true retry: its requester used its key
/// before, for exactly this request.
fn first_told<'s>(s: &'s State, env: &Envelope) -> Option<&'s [EventKind]> {
    s.key_use(actor_of(&env.request), env.key)
        .filter(|first| first.claim == Claim::of(&env.request))
        .map(|first| first.told.as_slice())
}

/// Whether `env` is a true retry.
fn is_retry(s: &State, env: &Envelope) -> bool {
    first_told(s, env).is_some()
}

// ───────────── Invariants ─────────────

/// I1 – IDs are unique: every assigned ID is below the counter,
/// and no todo is both active and deleted.
#[must_use]
pub fn ids_consistent(s: &State) -> Verdict {
    let active = s
        .todos
        .keys()
        .map(|id| id.get() < s.next_id && !s.deleted.contains(id));
    let deleted = s.deleted.iter().map(|id| id.get() < s.next_id);
    Verdict::every(active.chain(deleted))
}

// ───────────── Safety ─────────────

/// P1 – A guest never triggers anything other than logging.
#[must_use]
pub fn guest_only_logs(req: &Request, out: &Outcome) -> Verdict {
    match req {
        Request::Guest(_) => Verdict::every(
            domain_events(out).map(|e| matches!(e, EventKind::Logged { actor: None, .. })),
        ),
        Request::User(..) => Verdict::NotApplicable,
    }
}

/// P2 – Nobody acts on behalf of someone else: every event names the requester, and the record
/// of the request's key names exactly this request and what it is told, its other events (a key
/// is recorded as the requester's own, for what it was used for and what that came to).
#[must_use]
pub fn acts_only_as_self(req: &Request, out: &Outcome) -> Verdict {
    let me = actor_of(req);
    let others: Vec<&EventKind> = domain_events(out).collect();
    Verdict::every(committed(out).iter().map(Event::kind).map(|e| match e {
        EventKind::Created { owner, .. } => Some(*owner) == me,
        EventKind::Completed { by, .. }
        | EventKind::Reopened { by, .. }
        | EventKind::Deleted { by, .. } => Some(*by) == me,
        EventKind::Logged { actor, .. } => *actor == me,
        EventKind::KeyUsed { claim, told, .. } => {
            *claim == Claim::of(req) && told.iter().eq(others.iter().copied())
        }
    }))
}

/// P3 – Only the owner can complete, reopen or delete a todo.
#[must_use]
pub fn only_owner_mutates(before: &State, out: &Outcome) -> Verdict {
    Verdict::every(domain_events(out).filter_map(|e| match e {
        EventKind::Completed { id, by }
        | EventKind::Reopened { id, by }
        | EventKind::Deleted { id, by } => {
            Some(before.todos.get(id).is_some_and(|t| t.owner == *by))
        }
        EventKind::Created { .. } | EventKind::Logged { .. } | EventKind::KeyUsed { .. } => None,
    }))
}

/// P4 – A new todo gets an ID that was never used before.
#[must_use]
pub fn created_ids_fresh(before: &State, out: &Outcome) -> Verdict {
    Verdict::every(domain_events(out).filter_map(|e| match e {
        EventKind::Created { id, .. } => {
            Some(!before.todos.contains_key(id) && !before.deleted.contains(id))
        }
        EventKind::Completed { .. }
        | EventKind::Reopened { .. }
        | EventKind::Deleted { .. }
        | EventKind::Logged { .. }
        | EventKind::KeyUsed { .. } => None,
    }))
}

/// P5 – Deleted stays deleted. Forever.
#[must_use]
pub fn deleted_stays_deleted(before: &State, after: &State) -> Verdict {
    Verdict::every(
        before
            .deleted
            .iter()
            .map(|id| after.deleted.contains(id) && !after.todos.contains_key(id)),
    )
}

// P6 ("a rejected request changes nothing") is the frame property U5 below.

/// P7 – A view contains only todos the reader owns, exactly as they are stored.
#[must_use]
pub fn view_only_visible(s: &State, q: &QueryEnvelope, ans: &Answer) -> Verdict {
    Verdict::every(items(ans).iter().map(|v| {
        s.todo(v.id)
            .is_some_and(|t| t.owner == q.reader.user() && t.title == v.title && t.done == v.done)
    }))
}

/// P10 – A view answers the question asked: a list for the list; for one todo, that todo or
/// `NotFound`. With P7, a foreign todo and a missing one get the same answer.
#[must_use]
pub fn view_answers_query(q: &QueryEnvelope, ans: &Answer) -> Verdict {
    Verdict::of(match (q.query, ans) {
        (Query::MyTodos, Ok(View::Todos(_))) | (Query::Todo { .. }, Err(QueryError::NotFound)) => {
            true
        }
        (Query::Todo { id }, Ok(View::Todo(v))) => v.id == id,
        (Query::MyTodos, Ok(View::Todo(_)) | Err(QueryError::NotFound))
        | (Query::Todo { .. }, Ok(View::Todos(_))) => false,
    })
}

/// P8 – Idempotency: a key is never used twice. A request whose key its requester has already
/// used commits nothing, whatever it asks for: a retry is not carried out again (F9 says what it
/// is told), and another request with the key is refused (P12). (That it then changes nothing is
/// its frame, U5.)
#[must_use]
pub fn retry_is_noop(before: &State, env: &Envelope, out: &Outcome) -> Verdict {
    Verdict::when(key_used(before, env), committed(out).is_empty())
}

/// P9 – An accepted request uses up its key, for its requester, so a retry cannot repeat it.
#[must_use]
pub fn accepted_uses_key(env: &Envelope, out: &Outcome, after: &State) -> Verdict {
    Verdict::when(out.is_ok(), key_used(after, env))
}

/// P12 – A key never applies two different requests: a request whose key its requester already
/// used for a different request (another command, another todo, another title or message) is
/// refused as `KeyReused`, never taken as a retry. Only the requester's own requests count: the
/// same key from someone else is another key.
#[must_use]
pub fn reused_key_is_refused(before: &State, env: &Envelope, out: &Outcome) -> Verdict {
    Verdict::when(
        key_used(before, env) && !is_retry(before, env),
        *out == Err(DecideError::KeyReused),
    )
}

// ─ Progress (only for fresh keys, ones the requester has not used, except F9: the true retry) ─

/// F9 – A true retry gets the original outcome: sent again by the same requester with the same
/// key, the same request is told exactly what the request it repeats was told (a create's retry
/// the same new todo; a retried complete of a todo deleted since, the original success), and
/// nothing is carried out again (P8). It is accepted as a retry, as the request it repeats was
/// accepted (a key is used up only by an accepted request, P9), never decided again on what
/// happened since.
#[must_use]
pub fn retry_gets_the_original_outcome(before: &State, env: &Envelope, out: &Outcome) -> Verdict {
    match first_told(before, env) {
        Some(told) => Verdict::of(*out == Ok(Accepted::Retry(told.to_vec()))),
        None => Verdict::NotApplicable,
    }
}

/// F1 – A logged-in user can create a todo while IDs are left; afterwards exactly
/// this one new todo exists, open, owned by them.
#[must_use]
pub fn create_works(before: &State, env: &Envelope, after: &State) -> Verdict {
    let Request::User(who, UserCmd::Create { title }) = &env.request else {
        return Verdict::NotApplicable;
    };
    let id = TodoId::from_raw(before.next_id);
    Verdict::when(
        !key_used(before, env) && before.next_id != u32::MAX,
        after.todos.len() == before.todos.len().saturating_add(1)
            && after
                .todo(id)
                .is_some_and(|t| t.owner == who.user() && t.title == *title && !t.done),
    )
}

/// F10 – Creating a todo uses up exactly one ID: afterwards the ID counter is exactly one higher
/// than before, so no ID is skipped and creates do not run out of IDs early.
#[must_use]
pub fn create_uses_one_id(before: &State, env: &Envelope, after: &State) -> Verdict {
    let Request::User(_, UserCmd::Create { .. }) = &env.request else {
        return Verdict::NotApplicable;
    };
    Verdict::when(
        !key_used(before, env) && before.next_id != u32::MAX,
        before.next_id.checked_add(1) == Some(after.next_id),
    )
}

/// F2 – The owner can always complete their todo.
#[must_use]
pub fn owner_can_complete(before: &State, env: &Envelope, after: &State) -> Verdict {
    let Request::User(who, UserCmd::Complete { id }) = &env.request else {
        return Verdict::NotApplicable;
    };
    let owner = before.todo(*id).is_some_and(|t| t.owner == who.user());
    Verdict::when(
        owner && !key_used(before, env),
        after.todo(*id).is_some_and(|now| now.done),
    )
}

/// F8 – The owner can always reopen their todo: afterwards it is open.
#[must_use]
pub fn owner_can_reopen(before: &State, env: &Envelope, after: &State) -> Verdict {
    let Request::User(who, UserCmd::Reopen { id }) = &env.request else {
        return Verdict::NotApplicable;
    };
    let owner = before.todo(*id).is_some_and(|t| t.owner == who.user());
    Verdict::when(
        owner && !key_used(before, env),
        after.todo(*id).is_some_and(|now| !now.done),
    )
}

/// F3 – The owner can always delete their todo.
#[must_use]
pub fn owner_can_delete(before: &State, env: &Envelope, after: &State) -> Verdict {
    let Request::User(who, UserCmd::Delete { id }) = &env.request else {
        return Verdict::NotApplicable;
    };
    let owner = before.todo(*id).is_some_and(|t| t.owner == who.user());
    Verdict::when(
        owner && !key_used(before, env),
        after.todo(*id).is_none() && after.deleted.contains(id),
    )
}

/// F4 – Logging works for everyone and leaves exactly one entry.
#[must_use]
pub fn logging_is_recorded(before: &State, env: &Envelope, out: &Outcome) -> Verdict {
    let message = match &env.request {
        Request::Guest(GuestCmd::Log { message }) | Request::User(_, UserCmd::Log { message }) => {
            message
        }
        Request::User(
            _,
            UserCmd::Create { .. }
            | UserCmd::Complete { .. }
            | UserCmd::Reopen { .. }
            | UserCmd::Delete { .. },
        ) => {
            return Verdict::NotApplicable;
        }
    };
    let expected = EventKind::Logged {
        actor: actor_of(&env.request),
        message: message.clone(),
    };
    let logged: Vec<&EventKind> = domain_events(out).collect();
    Verdict::when(!key_used(before, env), logged.as_slice() == [&expected])
}

/// F5 – The owner sees their own todos: the list holds each of them once, in ID order, and
/// asking for one of them by ID finds it.
#[must_use]
pub fn owner_sees_own(s: &State, q: &QueryEnvelope, ans: &Answer) -> Verdict {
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
            // Applies once the reader owns a todo or is shown one.
            Verdict::when(!own.is_empty() || !listed.is_empty(), listed == own)
        }
        Query::Todo { id } => Verdict::when(
            s.todo(id).is_some_and(|t| t.owner == me),
            items(ans).iter().any(|v| v.id == id),
        ),
    }
}

/// F6 – What was committed survives a restart: replaying the journal of every commit so far,
/// from the initial state, gives exactly the current state. (Unconditional.)
#[must_use]
pub fn journal_restores(replay: Replay, journal: &[Entry], s: &State) -> Verdict {
    Verdict::of(
        journal
            .iter()
            .try_fold(State::default(), replay)
            .is_ok_and(|restored| restored == *s),
    )
}

/// F7 – The request log replays: rerunning every logged request in log order, from the initial
/// state, as its claim with its key, gives each one the outcome the log records, and ends in the
/// current state. (A log written out of commit order, or one that leaves out something `decide`
/// depends on, does not. A request whose record failed has no line, and changed nothing: P13.)
/// (Unconditional.)
#[must_use]
pub fn log_replays(rerun: RerunStep, log: &[Record], s: &State) -> Verdict {
    Verdict::of(
        log.iter()
            .try_fold(State::default(), |state, line| {
                rerun_line(rerun, state, line)
            })
            .is_some_and(|replayed| replayed == *s),
    )
}

/// One step of F7: `line` rerun on `replayed`, the state the log before it reran to. The state
/// after, or `None` when the rerun outcome is not the one the line records.
#[must_use]
pub fn rerun_line(rerun: RerunStep, replayed: State, line: &Record) -> Option<State> {
    let (after, outcome) = rerun(replayed, line.key, &line.claim);
    let rerun_as = Envelope {
        key: line.key,
        request: line.claim.request(),
    };
    (Record::of(&rerun_as, &outcome) == *line).then_some(after)
}

// ───────────── Write-ahead: nothing counts before it is recorded ─────────────

/// P13 – Nothing counts before it is recorded: a request whose record (its log line and, if it
/// is carried out now, its journal entry) could not be written is neither applied nor answered.
/// The state is exactly as before (no todo, no counter, no key changed), and the requester is
/// told nothing: the shell answers "unavailable", and the client retries with the same key.
/// `told` is what the store told the requester, `None` for nothing.
#[must_use]
pub fn unrecorded_is_not_carried_out(
    recorded: bool,
    told: Option<&Outcome>,
    before: &State,
    after: &State,
) -> Verdict {
    Verdict::when(!recorded, told.is_none() && before == after)
}

/// U7 – A request whose record could not be written changes nothing at all: the state and the
/// journal stay exactly as they were (a journal entry written for it before its log line failed
/// is taken back). So nothing of it survives a restart either, and its retry is decided afresh.
#[must_use]
pub fn unrecorded_changes_nothing(
    recorded: bool,
    before: (&State, &[Entry]),
    after: (&State, &[Entry]),
) -> Verdict {
    Verdict::when(!recorded, before == after)
}

// ───────────── Frame: what each step may change ─────────────

/// One place in the state a step may change. A step's [`Footprint`] lists them; every other
/// place must be exactly as it was. A new place needs its own line in [`changes_only`] (the
/// `match` there is exhaustive), and a new field of `State` or of a todo is unchanged by every
/// step until a place names it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Place {
    /// The todo with this ID as a whole: it may appear or disappear.
    Todo(TodoId),
    /// Only whether the todo with this ID is done; its owner and title stay.
    Done(TodoId),
    /// Whether this ID is on the deleted list.
    Deleted(TodoId),
    /// Whether this requester's idempotency key is recorded as used, for which request and with
    /// what it was told (`None` = the guests).
    Key(Option<UserId>, IdempotencyKey),
    /// The counter of issued todo IDs.
    NextId,
}

/// The frame properties, one per arm of [`footprint`]. Listed so that the model checker reports
/// one whose arm it never reaches as vacuous; a rule missing here is still checked.
pub const FRAMES: [&str; 6] = [U1, U2, U3, U4, U5, U6];
const U1: &str = "U1 create_changes_only_the_new_todo";
const U2: &str = "U2 complete_changes_only_its_status";
const U3: &str = "U3 delete_changes_only_its_todo";
const U4: &str = "U4 logging_changes_only_its_key";
const U5: &str = "U5 refused_changes_nothing";
const U6: &str = "U6 reopen_changes_only_its_status";

/// What one step may change: the frame property that names it, and its places.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Footprint {
    /// The frame property's identifier and name, reported when it is violated.
    pub rule: &'static str,
    /// The places the step may change.
    pub places: Vec<Place>,
}

/// The frame of every step, declared per command: which places it may change. It is decided by
/// the rules, not by what the implementation returned, so a request the rules refuse has an
/// empty footprint even if an implementation accepts it. Every accepted request also records
/// its own key, as the requester's (P9); no other key changes. The `match` is exhaustive: a new
/// command does not compile until its frame is declared here.
#[must_use]
pub fn footprint(before: &State, env: &Envelope, out: &Outcome) -> Footprint {
    let refused = Footprint {
        rule: U5,
        places: vec![],
    };
    if out.is_err() || key_used(before, env) {
        return refused;
    }
    let key = Place::Key(actor_of(&env.request), env.key);
    let owned_by_requester = |id: &TodoId, who: &crate::auth::Authenticated| {
        before.todo(*id).is_some_and(|t| t.owner == who.user())
    };
    match &env.request {
        Request::User(_, UserCmd::Create { .. }) if before.next_id != u32::MAX => Footprint {
            rule: U1,
            places: vec![
                Place::Todo(TodoId::from_raw(before.next_id)),
                Place::NextId,
                key,
            ],
        },
        Request::User(who, UserCmd::Complete { id }) if owned_by_requester(id, who) => Footprint {
            rule: U2,
            places: vec![Place::Done(*id), key],
        },
        Request::User(who, UserCmd::Reopen { id }) if owned_by_requester(id, who) => Footprint {
            rule: U6,
            places: vec![Place::Done(*id), key],
        },
        Request::User(who, UserCmd::Delete { id }) if owned_by_requester(id, who) => Footprint {
            rule: U3,
            places: vec![Place::Todo(*id), Place::Deleted(*id), key],
        },
        Request::Guest(GuestCmd::Log { .. }) | Request::User(_, UserCmd::Log { .. }) => Footprint {
            rule: U4,
            places: vec![key],
        },
        Request::User(
            _,
            UserCmd::Create { .. }
            | UserCmd::Complete { .. }
            | UserCmd::Reopen { .. }
            | UserCmd::Delete { .. },
        ) => refused,
    }
}

/// The state with every place of `places` blanked out: what a step with this footprint must
/// leave exactly as it was.
fn outside(s: &State, places: &[Place]) -> State {
    let mut rest = s.clone();
    for place in places {
        match place {
            Place::Todo(id) => {
                rest.todos.remove(id);
            }
            Place::Done(id) => {
                if let Some(t) = rest.todos.get_mut(id) {
                    t.done = false;
                }
            }
            Place::Deleted(id) => {
                rest.deleted.remove(id);
            }
            Place::Key(actor, key) => {
                rest.used_keys.remove(&(*actor, *key));
            }
            Place::NextId => rest.next_id = 0,
        }
    }
    rest
}

/// The frame check behind every `U…` property: a step changes nothing outside its footprint.
/// Before and after are equal once the footprint's places are blanked out in both.
///
/// * U1 – Creating a todo changes only: the new todo (under the counter's ID), the ID counter,
///   and the request's key.
/// * U2 – The owner completing a todo changes only: that todo's status, and the request's key.
/// * U3 – The owner deleting a todo changes only: that todo (it is removed and put on the
///   deleted list), and the request's key.
/// * U4 – Logging changes only the request's key.
/// * U5 – A refused request (a foreign or missing todo, no ID left, a key reused for another
///   request, or rejected by the implementation) and a retry change nothing, not even the key.
/// * U6 – The owner reopening a todo changes only: that todo's status, and the request's key.
#[must_use]
pub fn changes_only(footprint: &Footprint, before: &State, after: &State) -> bool {
    outside(before, &footprint.places) == outside(after, &footprint.places)
}

// ───────────── Restore ─────────────

/// The events a journal entry stores.
fn stored_events(entry: &Entry) -> Vec<Event> {
    entry.events.iter().cloned().map(Event::new).collect()
}

/// P11 – Restoring an entry applies exactly the events it stores, nothing else. (Says nothing
/// about an entry restore refuses: a refusal changes nothing.)
#[must_use]
pub fn restore_applies_stored(
    before: &State,
    entry: &Entry,
    restored: &Result<State, Divergence>,
) -> Verdict {
    match restored {
        Ok(after) => Verdict::of(apply_all(before.clone(), &stored_events(entry)) == *after),
        Err(_) => Verdict::NotApplicable,
    }
}

// ───── Noninterference: what one user is told never depends on another's data ─────
// A property of two runs at once (a hyperproperty): run the same requests of one observer in two
// worlds that differ only in what the observer may not see; they must be told the same. This
// catches indirect flows that no single-state rule sees: an error that differs between a foreign
// and a missing todo, an ID that counts other people's actions, a key another user can block.
// Every flow that remains is declared as a `D…` declassification, in plain words, and allowed by
// name; N1 and N2 allow nothing else.

/// Who observes: a user, or the guests (`None`). The guests are one observer: the server cannot
/// tell them apart, so the key of one guest is the key of every guest.
pub type Observer = Option<UserId>;

/// D1 – A user who creates a todo learns how many todos were created before it, by anyone: todo
/// IDs are numbered in one sequence for everyone, and a new todo's ID is its number. (When the
/// numbers are used up, every create is refused, which tells the same.)
#[must_use]
pub fn todos_created(s: &State) -> usize {
    s.todos.len().saturating_add(s.deleted.len())
}

/// What an observer may learn of other people's data: exactly the declassifications (`D…`). A
/// new flow is a new field here with its `D…` sentence, and needs approval like every spec
/// change.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Released {
    /// D1 – how many todos were created, by anyone.
    pub todos_created: usize,
}

/// What the declassifications release in `s`.
#[must_use]
pub fn released(s: &State) -> Released {
    Released {
        todos_created: todos_created(s),
    }
}

/// Everything of a state an observer may know. Two states with the same `Seen` for an observer
/// are the same for them.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Seen {
    /// Their own todos as stored: ID, title, done.
    pub todos: Vec<(TodoId, Title, bool)>,
    /// The idempotency keys they have used, each with the request they used it for and what that
    /// request was told.
    pub keys: Vec<(IdempotencyKey, Claim, Vec<EventKind>)>,
    /// What the declassifications release.
    pub released: Released,
}

/// What `observer` may know of `s`: their own todos and keys, and what `D…` releases.
#[must_use]
pub fn seen_by(s: &State, observer: Observer) -> Seen {
    Seen {
        todos: s
            .todos
            .iter()
            .filter(|(_, t)| Some(t.owner) == observer)
            .map(|(id, t)| (*id, t.title.clone(), t.done))
            .collect(),
        keys: s
            .used_keys
            .iter()
            .filter(|((actor, _), _)| *actor == observer)
            .map(|((_, key), first)| (*key, first.claim.clone(), first.told.clone()))
            .collect(),
        released: released(s),
    }
}

/// One thing an observer does.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Act {
    /// A request.
    Request(Envelope),
    /// A query.
    Query(QueryEnvelope),
}

/// What an observer is told: everything the core hands back for them. A shell shows a part of it
/// (an ID, a status code) and nothing else; what a shell adds (timing, response size, log lines)
/// is outside this model.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Told {
    /// For a request: what it was accepted as (the events decided, or what a retry is told
    /// again), or why it was refused.
    Outcome(Outcome),
    /// For a query: the answer.
    Answer(Answer),
}

/// The shape of a whole write step of an implementation: what it decided, and the state it
/// left. So the spec can judge broken `apply`s and stores, not only broken `decide`s.
pub type Step = fn(&State, &Envelope) -> (Outcome, State);

/// What `acts`, done one after another from `s`, tell whoever does them.
#[must_use]
pub fn told(step: Step, ask: Ask, s: &State, acts: &[Act]) -> Vec<Told> {
    let mut now = s.clone();
    let mut told = Vec::new();
    for act in acts {
        match act {
            Act::Request(env) => {
                let (out, after) = step(&now, env);
                told.push(Told::Outcome(out));
                now = after;
            }
            Act::Query(q) => told.push(Told::Answer(ask(&now, q))),
        }
    }
    told
}

/// N1 – Others' data never shows: in two states that are the same for an observer (their own
/// todos and keys, and what `D…` releases), the same requests and queries of theirs tell them the
/// same. Nothing else (other people's todos, titles, status, deletions, keys) can be learned from
/// what they are told.
#[must_use]
pub fn others_data_never_shows(
    observer: Observer,
    left: (&State, &[Told]),
    right: (&State, &[Told]),
) -> Verdict {
    Verdict::when(
        seen_by(left.0, observer) == seen_by(right.0, observer),
        left.1 == right.1,
    )
}

/// N2 – Others' actions never show: in two runs where an observer does the same requests and
/// queries, with any requests of other users and guests in between, the observer is told the
/// same, as long as what `D…` released was the same in both runs at every one of their steps.
/// (Once it differed, the observer has learned something declared, and may act on it.) Each run
/// is what `D…` released at each of the observer's steps, and what each step told them.
#[must_use]
pub fn others_actions_never_show(
    left: (&[Released], &[Told]),
    right: (&[Released], &[Told]),
) -> Verdict {
    Verdict::when(left.0 == right.0, left.1 == right.1)
}

// ───────────── Outcomes: what each kind of request and query can come to ─────────────
// The model checker records, for every kind of input and every kind of outcome, the shortest
// trace that reaches it. Every combination must be reached somewhere in the explored world, or be
// ruled out here, by an `X…` statement in plain words that the model checker confirms (it never
// happens). A combination that is neither is a gap: the world is too small, or the spec does not
// say why it cannot happen.

/// Every kind of request.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Command {
    /// A guest leaves a log message.
    GuestLog,
    /// A user creates a todo.
    Create,
    /// A user completes a todo.
    Complete,
    /// A user reopens a todo.
    Reopen,
    /// A user deletes a todo.
    Delete,
    /// A user leaves a log message.
    Log,
}

impl Command {
    /// Every kind of request. (A kind the model checker reaches that is missing here fails the
    /// coverage check.)
    pub const ALL: [Self; 6] = [
        Self::GuestLog,
        Self::Create,
        Self::Complete,
        Self::Reopen,
        Self::Delete,
        Self::Log,
    ];

    /// The kind of `request`. Exhaustive: a new command does not compile until it has a kind.
    #[must_use]
    pub const fn of(request: &Request) -> Self {
        match request {
            Request::Guest(GuestCmd::Log { .. }) => Self::GuestLog,
            Request::User(_, UserCmd::Create { .. }) => Self::Create,
            Request::User(_, UserCmd::Complete { .. }) => Self::Complete,
            Request::User(_, UserCmd::Reopen { .. }) => Self::Reopen,
            Request::User(_, UserCmd::Delete { .. }) => Self::Delete,
            Request::User(_, UserCmd::Log { .. }) => Self::Log,
        }
    }
}

/// What a request comes to.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Came {
    /// Accepted, and something happened: a todo created, completed, reopened or deleted, a
    /// message logged.
    Done,
    /// Accepted with nothing left to do: only its key is recorded.
    NothingToDo,
    /// A retry: its requester has used its key before, for this request, so it decides nothing and
    /// is told the original outcome.
    Retry,
    /// Refused, and why.
    Refused(DecideError),
}

impl Came {
    /// Every kind of outcome, every refusal included.
    pub const ALL: [Self; 6] = [
        Self::Done,
        Self::NothingToDo,
        Self::Retry,
        Self::Refused(DecideError::NotFound),
        Self::Refused(DecideError::IdSpaceExhausted),
        Self::Refused(DecideError::KeyReused),
    ];

    /// What `out` is, for the request `env` on `before`.
    #[must_use]
    pub fn of(before: &State, env: &Envelope, out: &Outcome) -> Self {
        match out {
            Err(e) => Self::Refused(*e),
            Ok(_) if key_used(before, env) => Self::Retry,
            Ok(_) if domain_events(out).next().is_none() => Self::NothingToDo,
            Ok(_) => Self::Done,
        }
    }
}

/// X1 – Only completing a todo that is already done, or reopening one that is already open, is
/// accepted with nothing to do: a log always records its message, a create always adds a todo, a
/// delete always removes one.
const X1: &str = "X1 only_a_status_change_can_have_nothing_to_do";
/// X2 – Logs and creates name no todo, so they are never refused as not found.
const X2: &str = "X2 only_requests_for_a_todo_find_nothing";
/// X3 – Only a create takes an ID, so only a create is refused for want of one.
const X3: &str = "X3 only_a_create_runs_out_of_ids";

/// What a kind of request can never come to, by its `X…` statement; `None`: it can, and the model
/// checker must reach it. Exhaustive, without a catch-all: a new command or a new refusal does not
/// compile until every combination with it is decided here.
#[must_use]
pub const fn request_ruled_out(command: Command, came: Came) -> Option<&'static str> {
    use Came::{Done, NothingToDo, Refused, Retry};
    use Command::{Complete, Create, Delete, GuestLog, Log, Reopen};
    use DecideError::{IdSpaceExhausted, KeyReused, NotFound};
    match (command, came) {
        (
            GuestLog | Create | Complete | Reopen | Delete | Log,
            Done | Retry | Refused(KeyReused),
        )
        | (Complete | Reopen, NothingToDo | Refused(NotFound))
        | (Delete, Refused(NotFound))
        | (Create, Refused(IdSpaceExhausted)) => None,
        (GuestLog | Create | Delete | Log, NothingToDo) => Some(X1),
        (GuestLog | Create | Log, Refused(NotFound)) => Some(X2),
        (GuestLog | Complete | Reopen | Delete | Log, Refused(IdSpaceExhausted)) => Some(X3),
    }
}

/// Every kind of query.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Asked {
    /// The reader's todos.
    MyTodos,
    /// One todo.
    Todo,
}

impl Asked {
    /// Every kind of query.
    pub const ALL: [Self; 2] = [Self::MyTodos, Self::Todo];

    /// The kind of `query`. Exhaustive: a new query does not compile until it has a kind.
    #[must_use]
    pub const fn of(query: &Query) -> Self {
        match query {
            Query::MyTodos => Self::MyTodos,
            Query::Todo { .. } => Self::Todo,
        }
    }
}

/// What a query is answered with.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Answered {
    /// An empty list.
    Empty,
    /// A list with at least one todo.
    Listed,
    /// One todo.
    Found,
    /// No answer, and why.
    Refused(QueryError),
}

impl Answered {
    /// Every kind of answer, every refusal included.
    pub const ALL: [Self; 4] = [
        Self::Empty,
        Self::Listed,
        Self::Found,
        Self::Refused(QueryError::NotFound),
    ];

    /// What `ans` is.
    #[must_use]
    pub fn of(ans: &Answer) -> Self {
        match ans {
            Ok(View::Todos(items)) if items.is_empty() => Self::Empty,
            Ok(View::Todos(_)) => Self::Listed,
            Ok(View::Todo(_)) => Self::Found,
            Err(e) => Self::Refused(*e),
        }
    }
}

/// X4 – The list of one's own todos is always answered, never refused; it may be empty.
const X4: &str = "X4 the_list_is_never_refused";
/// X5 – A list query is answered with a list, a query for one todo with that todo or `NotFound`
/// (P10).
const X5: &str = "X5 an_answer_has_the_shape_of_its_question";

/// What a kind of query can never be answered with, by its `X…` statement; `None`: it can, and
/// the model checker must reach it. Exhaustive, without a catch-all, like [`request_ruled_out`].
#[must_use]
pub const fn query_ruled_out(asked: Asked, answered: Answered) -> Option<&'static str> {
    use Answered::{Empty, Found, Listed, Refused};
    match (asked, answered) {
        (Asked::MyTodos, Empty | Listed) | (Asked::Todo, Found | Refused(QueryError::NotFound)) => {
            None
        }
        (Asked::MyTodos, Refused(QueryError::NotFound)) => Some(X4),
        (Asked::MyTodos, Found) | (Asked::Todo, Empty | Listed) => Some(X5),
    }
}

// ───────────── Answered questions ─────────────

/// Behaviour the spec allows that may not be intended, asked as a yes/no question (the catalogue
/// prints the open ones) and answered "intended" by the user. An answer "not intended" becomes a
/// property instead, and a flow to another user a `D…`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Intended {
    /// The question's key, as the catalogue prints it (e.g. `"key-reused Create"`).
    pub question: &'static str,
    /// The user's answer, in plain words: why it is intended.
    pub answer: &'static str,
}

/// Every question answered "intended". The catalogue lists these as answered, and fails on a note
/// whose question no longer comes up (the behaviour changed: the note is stale).
pub const INTENDED: &[Intended] = &[
    Intended {
        question: "nothing-to-do complete or reopen",
        answer: "Intended: completing a todo that is already done, or reopening one that is already open, is accepted and uses up its key.",
    },
    Intended {
        question: "order create+create",
        answer: "Intended: when two users create at the same time, the order of arrival decides which todo gets which ID.",
    },
    Intended {
        question: "one-way Key",
        answer: "Intended for the template: a used key stays used forever, so a late retry can never run twice. Production systems usually expire keys after a fixed window (e.g. 24 h); that would be a named rule, with the time entering through the Envelope (references/operations.md, idempotency).",
    },
    Intended {
        question: "after-end complete or reopen → retry",
        answer: "Intended: a retry must return the original outcome, because the original request did happen; refusing it would tell the client its earlier request failed, which is false. A new request with a new key on a deleted todo is still refused.",
    },
];

// ───────────── Everything together ─────────────

/// Every property of one read, judged: what `ans`, the answer to `q` on `s`, says of each.
#[must_use]
pub fn judge_query(s: &State, q: &QueryEnvelope, ans: &Answer) -> [(Verdict, &'static str); 3] {
    [
        (view_only_visible(s, q, ans), "P7 view_only_visible"),
        (view_answers_query(q, ans), "P10 view_answers_query"),
        (owner_sees_own(s, q, ans), "F5 owner_sees_own"),
    ]
}

/// Judges one read of an implementation. `Err` names the first violated property.
///
/// # Errors
/// The identifier and name of the violated property.
pub fn check_query(ask: Ask, s: &State, q: &QueryEnvelope) -> Result<(), &'static str> {
    first_violated(&judge_query(s, q, &ask(s, q)))
}

/// Judges one step of an implementation: `decide` on `before`, committed onto `before`.
/// `Err` names the first violated property.
///
/// # Errors
/// The identifier and name of the violated property.
pub fn check_step(decide: Decide, before: &State, env: &Envelope) -> Result<(), &'static str> {
    let out = decide(before, env);
    let after = apply_all(before.clone(), committed(&out));
    check_commit(before, env, &out, &after)
}

/// Judges one restored journal entry: if `replay` accepts it onto `before`, it must apply what
/// the entry stores (P11), and that must be a commit the spec allows for the request the entry
/// claims (every property of `check_commit`). A refused entry changes nothing and passes.
///
/// # Errors
/// The identifier and name of the violated property.
pub fn check_replay(replay: Replay, before: &State, entry: &Entry) -> Result<(), &'static str> {
    first_violated(&judge_replay(replay, before, entry))
}

/// Every property of one restored journal entry, judged (see [`check_replay`]).
#[must_use]
pub fn judge_replay(replay: Replay, before: &State, entry: &Entry) -> Vec<(Verdict, &'static str)> {
    let restored = replay(before.clone(), entry);
    let mut judged = vec![(
        restore_applies_stored(before, entry, &restored),
        "P11 restore_applies_stored",
    )];
    if let Ok(after) = &restored {
        let out = Ok(Accepted::Now(stored_events(entry)));
        judged.extend(judge_commit(before, &entry.envelope(), &out, after));
    }
    judged
}

/// Judges one commit of a store: `out` is what it committed for `env`, `before` the state the
/// commit landed on, `after` the state it left. Atomicity is this check applied to every commit
/// of every interleaving: a store that decides on one snapshot and commits onto a state that has
/// changed since is caught by the same properties (a reused ID by P4, a second use of a key by
/// P8, an action on a todo deleted in between by P3). `Err` names the first violated property.
///
/// # Errors
/// The identifier and name of the violated property.
pub fn check_commit(
    before: &State,
    env: &Envelope,
    out: &Outcome,
    after: &State,
) -> Result<(), &'static str> {
    first_violated(&judge_commit(before, env, out, after))
}

/// Every property of one commit, judged, in the order [`check_commit`] reports them. The step's
/// frame property is judged; every other one in [`FRAMES`] does not apply to it.
#[must_use]
pub fn judge_commit(
    before: &State,
    env: &Envelope,
    out: &Outcome,
    after: &State,
) -> Vec<(Verdict, &'static str)> {
    let req = &env.request;
    let frame = footprint(before, env, out);
    let other_frames = FRAMES
        .iter()
        .filter(|rule| **rule != frame.rule)
        .map(|rule| (Verdict::NotApplicable, *rule));
    let checks: [(Verdict, &'static str); 18] = [
        (ids_consistent(before), "I1 ids_consistent (before)"),
        (guest_only_logs(req, out), "P1 guest_only_logs"),
        (acts_only_as_self(req, out), "P2 acts_only_as_self"),
        (only_owner_mutates(before, out), "P3 only_owner_mutates"),
        (created_ids_fresh(before, out), "P4 created_ids_fresh"),
        (
            deleted_stays_deleted(before, after),
            "P5 deleted_stays_deleted",
        ),
        (retry_is_noop(before, env, out), "P8 retry_is_noop"),
        (accepted_uses_key(env, out, after), "P9 accepted_uses_key"),
        (
            reused_key_is_refused(before, env, out),
            "P12 reused_key_is_refused",
        ),
        (
            retry_gets_the_original_outcome(before, env, out),
            "F9 retry_gets_the_original_outcome",
        ),
        (create_works(before, env, after), "F1 create_works"),
        (
            create_uses_one_id(before, env, after),
            "F10 create_uses_one_id",
        ),
        (
            owner_can_complete(before, env, after),
            "F2 owner_can_complete",
        ),
        (owner_can_reopen(before, env, after), "F8 owner_can_reopen"),
        (owner_can_delete(before, env, after), "F3 owner_can_delete"),
        (
            logging_is_recorded(before, env, out),
            "F4 logging_is_recorded",
        ),
        (Verdict::of(changes_only(&frame, before, after)), frame.rule),
        (ids_consistent(after), "I1 ids_consistent (after)"),
    ];
    checks.into_iter().chain(other_frames).collect()
}

/// Every property of one request at a store whose record write may fail, judged: whether its
/// record was written, what the requester was told (`None`: nothing), and the state and the
/// journal before and after (P13, U7). A request whose record was written is a commit, judged by
/// [`judge_commit`] as well.
#[must_use]
pub fn judge_record(
    recorded: bool,
    told: Option<&Outcome>,
    before: (&State, &[Entry]),
    after: (&State, &[Entry]),
) -> [(Verdict, &'static str); 2] {
    [
        (
            unrecorded_is_not_carried_out(recorded, told, before.0, after.0),
            "P13 unrecorded_is_not_carried_out",
        ),
        (
            unrecorded_changes_nothing(recorded, before, after),
            "U7 unrecorded_changes_nothing",
        ),
    ]
}

/// Judges two runs of the same acts of `observer`, one from each state (N1). The model checker
/// pairs every two reachable states that are the same for the observer.
///
/// # Errors
/// The identifier and name of the violated property.
pub fn check_noninterference(
    observer: Observer,
    left: (&State, &[Told]),
    right: (&State, &[Told]),
) -> Result<(), &'static str> {
    first_violated(&[(
        others_data_never_shows(observer, left, right),
        "N1 others_data_never_shows",
    )])
}

/// Judges two runs of an observer that differ in what others did in between (N2): for each run,
/// what `D…` released at each of the observer's steps, and what those steps told them.
///
/// # Errors
/// The identifier and name of the violated property.
pub fn check_interleaving(
    left: (&[Released], &[Told]),
    right: (&[Released], &[Told]),
) -> Result<(), &'static str> {
    first_violated(&[(
        others_actions_never_show(left, right),
        "N2 others_actions_never_show",
    )])
}
