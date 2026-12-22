//! # THE SPECIFICATION (app)
//!
//! The only file a human has to read and approve. Changing it requires the user's
//! explicit approval (enforced by the zdack hooks).
//!
//! * `I…` invariants – hold in every reachable state
//! * `P…` safety     – nothing bad happens
//! * `F…` progress   – the intended thing actually happens
//! * `U…` frame      – nothing changes that the event does not name ("unchanged"): the model
//!   changes only in the event's [`footprint`], and `update` asks for no effect the footprint
//!   does not list ([`changes_only`])
//!
//! `view` takes `&Model` and returns a `ViewModel`: that rendering changes nothing is
//! guaranteed by types, so it needs no frame property.
//!
//! No `N…` (noninterference) properties: the app core holds the data of one user, the one on
//! this device, so there is no other user whose data could show. The server core's N1 and N2
//! cover what the server tells this user.
//!
//! Stale answers: answers can arrive in another order than their requests were sent. A list that
//! was asked for before a change the app has since confirmed (a create, a completion, a reopen)
//! may be older than that change. The app knows the order of its own requests (their IDs), so it
//! never shows such a list (P10); it asks for the list again, once (F13, U11). This is about the
//! app's own changes only: the server never tells the app anything it did not ask for, so a
//! change made elsewhere (another device, another user of a shared list) shows only after the
//! next refresh or reload.
//!
//! Validation, as in the server core: every property returns a [`Verdict`] (`NotApplicable` when
//! its premise does not hold), and the model checker fails on a property that never applied in
//! the explored world (vacuous). Every kind of event comes to every kind of reaction
//! ([`Input`] × [`Reaction`]) somewhere in the world, unless an `X…` statement in [`ruled_out`]
//! says why it cannot, which the model checker confirms. The catalogue
//! (`cargo test --release -p app-core catalogue -- --nocapture`) prints the shortest trace to every
//! reaction and the questions about behaviour that may not be intended; each answer becomes a
//! property or a note in [`INTENDED`].

use crate::model::{ApiCall, ApiResult, Draft, Effect, Event, Model, Pending, Remote, RequestId};
use crate::view::view;
use alloc::vec;
use alloc::vec::Vec;
pub use domain::Verdict;
use domain::{Title, TodoId, Untrusted, first_violated};

/// The shape of an `update` function. The spec can judge any implementation,
/// including deliberately broken ones (see the teeth test).
pub type Update = fn(Model, &Event) -> (Model, Vec<Effect>);

fn draft_title(m: &Model) -> Option<Title> {
    Untrusted::new(m.draft.as_str().into()).parse().ok()
}

fn calls(effects: &[Effect]) -> impl Iterator<Item = &ApiCall> {
    effects.iter().map(|e| match e {
        Effect::Http { call, .. } => call,
    })
}

// ───────────── Invariants ─────────────

/// I1 – Every pending request ID was issued (is below the counter).
#[must_use]
pub fn pending_ids_issued(m: &Model) -> Verdict {
    Verdict::every(m.pending.keys().map(|id| id.get() < m.next_request))
}

/// What a request in flight is about: two requests about the same thing are never in flight at
/// once (I2). A completion and a reopen of one todo are both about its status.
#[derive(Clone, Copy, PartialEq, Eq)]
enum About {
    List,
    Create,
    Status(TodoId),
}

const fn about(p: Pending) -> About {
    match p {
        Pending::List => About::List,
        Pending::Create => About::Create,
        Pending::Complete(id) | Pending::Reopen(id) => About::Status(id),
    }
}

/// I2 – At most one list load, one create and one status change (a completion or a reopen) per
/// todo are in flight.
#[must_use]
pub fn no_duplicate_requests(m: &Model) -> Verdict {
    let count = |a: About| m.pending.values().filter(|p| about(**p) == a).count();
    Verdict::every(m.pending.values().map(|p| count(about(*p)) <= 1))
}

/// I3 – The latest confirmed change is never ahead of the request counter: every request the app
/// sends from now on comes after every change it has confirmed.
#[must_use]
pub fn last_change_issued(m: &Model) -> Verdict {
    Verdict::of(m.last_change <= m.next_request)
}

/// Whether the request with this ID was sent before the latest change the app confirmed.
fn sent_before_last_change(m: &Model, id: RequestId) -> bool {
    id.get() < m.last_change
}

/// Whether `event` confirms a change the app asked for: a create, completion or reopen in flight
/// answered with its success.
fn confirms_a_change(before: &Model, event: &Event) -> bool {
    let Event::HttpDone { id, result } = event else {
        return false;
    };
    matches!(
        (before.pending.get(id), result),
        (Some(Pending::Create), ApiResult::Created)
            | (Some(Pending::Complete(_)), ApiResult::Completed)
            | (Some(Pending::Reopen(_)), ApiResult::Reopened)
    )
}

/// Whether `event` is a list answer to a list request in flight that was sent before the latest
/// confirmed change: a stale list.
fn stale_list(before: &Model, event: &Event) -> bool {
    matches!(event, Event::HttpDone { id, result: ApiResult::Todos(_) }
        if before.pending.get(id) == Some(&Pending::List) && sent_before_last_change(before, *id))
}

/// Whether this todo is loaded with this status.
fn loaded_with(m: &Model, id: TodoId, done: bool) -> bool {
    matches!(&m.todos, Remote::Loaded(items) if items.iter().any(|t| t.id == id && t.done == done))
}

/// Whether a completion or a reopen of this todo is in flight.
fn changing(m: &Model, id: TodoId) -> bool {
    m.is_pending(Pending::Complete(id)) || m.is_pending(Pending::Reopen(id))
}

// ───────────── Safety ─────────────

/// P1 – No double submit: while a create is in flight, "add" does nothing.
#[must_use]
pub fn no_double_submit(before: &Model, event: &Event, effects: &[Effect]) -> Verdict {
    Verdict::when(
        matches!(event, Event::SubmitPressed { .. }) && before.is_pending(Pending::Create),
        effects.is_empty(),
    )
}

/// P2 – A created todo has exactly the title the user typed (and the key of this press).
#[must_use]
pub fn creates_what_user_typed(before: &Model, event: &Event, effects: &[Effect]) -> Verdict {
    Verdict::every(calls(effects).filter_map(|c| match c {
        ApiCall::CreateTodo { title, key } => Some(
            Some(title) == draft_title(before).as_ref()
                && matches!(event, Event::SubmitPressed { key: k } if k == key),
        ),
        ApiCall::ListTodos | ApiCall::CompleteTodo { .. } | ApiCall::ReopenTodo { .. } => None,
    }))
}

// P3 ("a response nobody is waiting for changes nothing") is the frame property U8 below.

/// P4 – Every effect gets a fresh ID that the app then waits for, with the matching purpose.
#[must_use]
pub fn effects_are_tracked(before: &Model, after: &Model, effects: &[Effect]) -> Verdict {
    Verdict::every(effects.iter().map(|e| match e {
        Effect::Http { id, call } => {
            let expected = match call {
                ApiCall::ListTodos => Pending::List,
                ApiCall::CreateTodo { .. } => Pending::Create,
                ApiCall::CompleteTodo { id: todo, .. } => Pending::Complete(*todo),
                ApiCall::ReopenTodo { id: todo, .. } => Pending::Reopen(*todo),
            };
            !before.pending.contains_key(id) && after.pending.get(id) == Some(&expected)
        }
    }))
}

/// P5 – The "add" button tells the truth: enabled exactly when pressing it does something.
#[must_use]
pub fn button_tells_the_truth(before: &Model, event: &Event, effects: &[Effect]) -> Verdict {
    Verdict::when(
        matches!(event, Event::SubmitPressed { .. }),
        view(before).can_submit != effects.is_empty(),
    )
}

/// P6 – Only loaded, open todos can be completed.
#[must_use]
pub fn complete_only_open_todos(before: &Model, effects: &[Effect]) -> Verdict {
    Verdict::every(calls(effects).filter_map(|c| match c {
        ApiCall::CompleteTodo { id, .. } => Some(loaded_with(before, *id, false)),
        ApiCall::ListTodos | ApiCall::CreateTodo { .. } | ApiCall::ReopenTodo { .. } => None,
    }))
}

/// P8 – Only loaded, done todos can be reopened.
#[must_use]
pub fn reopen_only_done_todos(before: &Model, effects: &[Effect]) -> Verdict {
    Verdict::every(calls(effects).filter_map(|c| match c {
        ApiCall::ReopenTodo { id, .. } => Some(loaded_with(before, *id, true)),
        ApiCall::ListTodos | ApiCall::CreateTodo { .. } | ApiCall::CompleteTodo { .. } => None,
    }))
}

/// P7 – Loaded data is never thrown away: a failed or odd refresh keeps the list on screen.
#[must_use]
pub fn loaded_data_is_kept(before: &Model, after: &Model) -> Verdict {
    Verdict::when(
        matches!(before.todos, Remote::Loaded(_)),
        matches!(after.todos, Remote::Loaded(_)),
    )
}

/// P9 – A confirmed change is remembered: once a create, completion or reopen is confirmed,
/// every request sent so far counts as sent before it, and none sent later does.
#[must_use]
pub fn confirmations_are_recorded(before: &Model, event: &Event, after: &Model) -> Verdict {
    Verdict::when(
        confirms_a_change(before, event),
        after.last_change == before.next_request,
    )
}

/// P10 – The screen never shows a list older than a change the app has already confirmed: a
/// list answer to a request sent before the latest confirmed change leaves the list as it was.
#[must_use]
pub fn no_stale_list_shown(before: &Model, event: &Event, after: &Model) -> Verdict {
    Verdict::when(stale_list(before, event), after.todos == before.todos)
}

// ───────────── Progress ─────────────

/// F1 – A valid draft is sent exactly once and the input is cleared.
#[must_use]
pub fn submit_works(before: &Model, event: &Event, after: &Model, effects: &[Effect]) -> Verdict {
    let Event::SubmitPressed { key } = event else {
        return Verdict::NotApplicable;
    };
    let Some(title) = draft_title(before) else {
        return Verdict::NotApplicable;
    };
    let creates: Vec<&ApiCall> = calls(effects).collect();
    Verdict::when(
        !before.is_pending(Pending::Create) && before.next_request != u64::MAX,
        creates.as_slice() == [&ApiCall::CreateTodo { title, key: *key }]
            && after.draft.as_str().is_empty(),
    )
}

/// F2 – An invalid draft is not sent and the user is told why.
#[must_use]
pub fn invalid_submit_explains(
    before: &Model,
    event: &Event,
    after: &Model,
    effects: &[Effect],
) -> Verdict {
    Verdict::when(
        matches!(event, Event::SubmitPressed { .. })
            && !before.is_pending(Pending::Create)
            && draft_title(before).is_none(),
        effects.is_empty() && view(after).draft_error.is_some(),
    )
}

/// F3 – A loaded list is shown exactly as received, unless it was asked for before the latest
/// confirmed change (then P10 and F13).
#[must_use]
pub fn list_is_shown(before: &Model, event: &Event, after: &Model) -> Verdict {
    let Event::HttpDone {
        id,
        result: ApiResult::Todos(items),
    } = event
    else {
        return Verdict::NotApplicable;
    };
    let shown: Vec<_> = view(after)
        .items
        .into_iter()
        .map(|i| (i.id, i.title, i.done))
        .collect();
    let received: Vec<_> = items
        .iter()
        .map(|t| (t.id, t.title.as_str().into(), t.done))
        .collect();
    Verdict::when(
        before.pending.get(id) == Some(&Pending::List) && !sent_before_last_change(before, *id),
        shown == received,
    )
}

/// F13 – A list answer to a request sent before the latest confirmed change asks for the list
/// again (once: U11). With F4 (a created todo reloads the list), F8 and F12 (a confirmed
/// completion or reopen marks its todo), this is the progress half of P10: after a confirmed
/// change, and with no further event but the answers, the list the screen ends up showing was
/// asked for after the change or has it marked: it contains the change. Checked over every reachable state by
/// `model_check::confirmed_changes_end_in_a_fresh_list`.
#[must_use]
pub fn stale_list_is_reloaded(before: &Model, event: &Event, effects: &[Effect]) -> Verdict {
    Verdict::when(
        stale_list(before, event) && before.next_request != u64::MAX,
        calls(effects).any(|c| *c == ApiCall::ListTodos),
    )
}

/// F14 – Every request uses up exactly one request ID: a step that sends requests raises the
/// counter by exactly their number, so no ID is skipped and IDs do not run out early.
#[must_use]
pub fn requests_use_one_id_each(before: &Model, after: &Model, effects: &[Effect]) -> Verdict {
    let counter = effects
        .iter()
        .try_fold(before.next_request, |next, effect| match effect {
            Effect::Http { .. } => next.checked_add(1),
        });
    Verdict::when(!effects.is_empty(), counter == Some(after.next_request))
}

/// F4 – After a successful create, the list is reloaded.
#[must_use]
pub fn create_refreshes(before: &Model, event: &Event, after: &Model) -> Verdict {
    let Event::HttpDone {
        id,
        result: ApiResult::Created,
    } = event
    else {
        return Verdict::NotApplicable;
    };
    Verdict::when(
        before.pending.get(id) == Some(&Pending::Create) && before.next_request != u64::MAX,
        after.is_pending(Pending::List),
    )
}

/// F5 – Opening the screen loads the list.
#[must_use]
pub fn start_loads(before: &Model, event: &Event, effects: &[Effect]) -> Verdict {
    Verdict::when(
        matches!(event, Event::Started)
            && !before.is_pending(Pending::List)
            && before.next_request != u64::MAX,
        calls(effects).any(|c| *c == ApiCall::ListTodos),
    )
}

/// F6 – A failure is shown to the user.
#[must_use]
pub fn failures_are_shown(before: &Model, event: &Event, after: &Model) -> Verdict {
    let Event::HttpDone {
        id,
        result: ApiResult::Failed(f),
    } = event
    else {
        return Verdict::NotApplicable;
    };
    Verdict::when(
        before.pending.contains_key(id),
        view(after).banner == Some(*f),
    )
}

/// F7 – Ticking a loaded, open todo sends exactly one completion with this press's key, unless a
/// change of its status is already in flight.
#[must_use]
pub fn complete_works(before: &Model, event: &Event, effects: &[Effect]) -> Verdict {
    let Event::CompletePressed { id, key } = event else {
        return Verdict::NotApplicable;
    };
    let sent: Vec<&ApiCall> = calls(effects).collect();
    Verdict::when(
        loaded_with(before, *id, false)
            && !changing(before, *id)
            && before.next_request != u64::MAX,
        sent.as_slice() == [&ApiCall::CompleteTodo { id: *id, key: *key }],
    )
}

/// F11 – Unticking a loaded, done todo sends exactly one reopen with this press's key, unless a
/// change of its status is already in flight.
#[must_use]
pub fn reopen_works(before: &Model, event: &Event, effects: &[Effect]) -> Verdict {
    let Event::ReopenPressed { id, key } = event else {
        return Verdict::NotApplicable;
    };
    let sent: Vec<&ApiCall> = calls(effects).collect();
    Verdict::when(
        loaded_with(before, *id, true) && !changing(before, *id) && before.next_request != u64::MAX,
        sent.as_slice() == [&ApiCall::ReopenTodo { id: *id, key: *key }],
    )
}

/// F8 – A successful completion marks that todo as done in the loaded list. (That it changes
/// nothing else is its frame, U7.)
#[must_use]
pub fn completion_marks_its_todo(before: &Model, event: &Event, after: &Model) -> Verdict {
    let Event::HttpDone {
        id,
        result: ApiResult::Completed,
    } = event
    else {
        return Verdict::NotApplicable;
    };
    let Some(Pending::Complete(target)) = before.pending.get(id) else {
        return Verdict::NotApplicable;
    };
    let Remote::Loaded(old) = &before.todos else {
        return Verdict::NotApplicable;
    };
    Verdict::when(
        old.iter().any(|t| t.id == *target),
        matches!(&after.todos, Remote::Loaded(new)
            if new.iter().filter(|t| t.id == *target).all(|t| t.done)
                && new.iter().any(|t| t.id == *target)),
    )
}

/// F12 – A successful reopen marks that todo as open in the loaded list. (That it changes nothing
/// else is its frame, U10.)
#[must_use]
pub fn reopen_marks_its_todo(before: &Model, event: &Event, after: &Model) -> Verdict {
    let Event::HttpDone {
        id,
        result: ApiResult::Reopened,
    } = event
    else {
        return Verdict::NotApplicable;
    };
    let Some(Pending::Reopen(target)) = before.pending.get(id) else {
        return Verdict::NotApplicable;
    };
    let Remote::Loaded(old) = &before.todos else {
        return Verdict::NotApplicable;
    };
    Verdict::when(
        old.iter().any(|t| t.id == *target),
        matches!(&after.todos, Remote::Loaded(new)
            if new.iter().filter(|t| t.id == *target).all(|t| !t.done)
                && new.iter().any(|t| t.id == *target)),
    )
}

/// F9 – While the first load is running, the screen shows a spinner.
#[must_use]
pub fn first_load_shows_spinner(before: &Model, after: &Model, effects: &[Effect]) -> Verdict {
    Verdict::when(
        calls(effects).any(|c| *c == ApiCall::ListTodos)
            && !matches!(before.todos, Remote::Loaded(_)),
        view(after).loading,
    )
}

/// F10 – A failed first load stops the spinner and explains why.
#[must_use]
pub fn failed_load_stops_spinner(before: &Model, event: &Event, after: &Model) -> Verdict {
    let Event::HttpDone { id, result } = event else {
        return Verdict::NotApplicable;
    };
    Verdict::when(
        before.pending.get(id) == Some(&Pending::List)
            && !matches!(result, ApiResult::Todos(_))
            && !matches!(before.todos, Remote::Loaded(_)),
        !view(after).loading && view(after).banner.is_some(),
    )
}

// ───────────── Frame: what each event may change ─────────────

/// One place in the model an event may change. An event's [`Footprint`] lists them; every other
/// place must be exactly as it was. A new place needs its own line in [`changes_only`] (the
/// `match` there is exhaustive), and a new field of `Model` is unchanged by every event until a
/// place names it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Place {
    /// The list as a whole: whether it is loading, loaded or failed, and its items.
    List,
    /// Only whether this loaded todo is done; its title and position stay.
    Done(TodoId),
    /// The input field's text.
    Draft,
    /// Whether the input field's error is shown.
    DraftError,
    /// The request with this ID: it may start waiting or stop waiting.
    Request(RequestId),
    /// The counter of issued request IDs.
    NextRequest,
    /// The error banner.
    Banner,
    /// The moment of the latest confirmed change (which requests were sent before it).
    LastChange,
}

/// The frame properties, one per kind of arm of [`footprint`]. Listed so that the model checker
/// reports one it never reaches as vacuous; a rule missing here is still checked.
pub const FRAMES: [&str; 11] = [U1, U2, U3, U4, U5, U6, U7, U8, U9, U10, U11];
const U1: &str = "U1 loading_changes_only_the_list";
const U2: &str = "U2 typing_changes_only_the_draft";
const U3: &str = "U3 submitting_changes_only_the_draft";
const U4: &str = "U4 ticking_changes_only_its_request";
const U5: &str = "U5 list_response_changes_only_the_list";
const U6: &str = "U6 create_response_changes_only_the_banner";
const U7: &str = "U7 completion_response_changes_only_its_todo";
const U8: &str = "U8 stale_response_changes_nothing";
const U9: &str = "U9 unticking_changes_only_its_request";
const U10: &str = "U10 reopen_response_changes_only_its_todo";
const U11: &str = "U11 stale_list_response_changes_only_its_reload";

/// What one event may change: the frame property that names it, its places, and the effects it
/// may ask for (each at most once).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Footprint {
    /// The frame property's identifier and name, reported when it is violated.
    pub rule: &'static str,
    /// The places the event may change.
    pub places: Vec<Place>,
    /// The effects the event may return, each at most once. No other effect.
    pub effects: Vec<Effect>,
}

/// The frame of every event: which places it may change and which effects it may ask for. A
/// new request always gets the counter's ID. The `match` is exhaustive: a new event does not
/// compile until its frame is declared here.
#[must_use]
pub fn footprint(before: &Model, event: &Event) -> Footprint {
    let next = RequestId::from_raw(before.next_request);
    let request = |call: ApiCall| Effect::Http { id: next, call };
    match event {
        Event::Started | Event::RefreshPressed => Footprint {
            rule: U1,
            places: vec![Place::List, Place::Request(next), Place::NextRequest],
            effects: vec![request(ApiCall::ListTodos)],
        },
        Event::DraftChanged(_) => Footprint {
            rule: U2,
            places: vec![Place::Draft, Place::DraftError],
            effects: vec![],
        },
        Event::SubmitPressed { key } => Footprint {
            rule: U3,
            places: vec![
                Place::Draft,
                Place::DraftError,
                Place::Request(next),
                Place::NextRequest,
            ],
            effects: draft_title(before)
                .map(|title| request(ApiCall::CreateTodo { title, key: *key }))
                .into_iter()
                .collect(),
        },
        Event::CompletePressed { id, key } => Footprint {
            rule: U4,
            places: vec![Place::Request(next), Place::NextRequest],
            effects: vec![request(ApiCall::CompleteTodo { id: *id, key: *key })],
        },
        Event::ReopenPressed { id, key } => Footprint {
            rule: U9,
            places: vec![Place::Request(next), Place::NextRequest],
            effects: vec![request(ApiCall::ReopenTodo { id: *id, key: *key })],
        },
        Event::HttpDone { id, result } => {
            let done = Place::Request(*id);
            match before.pending.get(id) {
                Some(Pending::List) if stale_list(before, event) => Footprint {
                    rule: U11,
                    places: vec![done, Place::Request(next), Place::NextRequest],
                    effects: vec![request(ApiCall::ListTodos)],
                },
                Some(Pending::List) => Footprint {
                    rule: U5,
                    places: vec![done, Place::List, Place::Banner],
                    effects: vec![],
                },
                Some(Pending::Create) if matches!(result, ApiResult::Created) => Footprint {
                    rule: U6,
                    places: vec![
                        done,
                        Place::Banner,
                        Place::LastChange,
                        Place::List,
                        Place::Request(next),
                        Place::NextRequest,
                    ],
                    effects: vec![request(ApiCall::ListTodos)],
                },
                Some(Pending::Create) => Footprint {
                    rule: U6,
                    places: vec![done, Place::Banner],
                    effects: vec![],
                },
                Some(Pending::Complete(todo)) => Footprint {
                    rule: U7,
                    places: if matches!(result, ApiResult::Completed) {
                        vec![done, Place::Done(*todo), Place::Banner, Place::LastChange]
                    } else {
                        vec![done, Place::Banner]
                    },
                    effects: vec![],
                },
                Some(Pending::Reopen(todo)) => Footprint {
                    rule: U10,
                    places: if matches!(result, ApiResult::Reopened) {
                        vec![done, Place::Done(*todo), Place::Banner, Place::LastChange]
                    } else {
                        vec![done, Place::Banner]
                    },
                    effects: vec![],
                },
                None => Footprint {
                    rule: U8,
                    places: vec![],
                    effects: vec![],
                },
            }
        }
    }
}

/// The model with every place of `places` blanked out: what an event with this footprint must
/// leave exactly as it was.
fn outside(m: &Model, places: &[Place]) -> Model {
    let mut rest = m.clone();
    for place in places {
        match place {
            Place::List => rest.todos = Remote::NotAsked,
            Place::Done(id) => {
                if let Remote::Loaded(items) = &mut rest.todos {
                    for t in items.iter_mut().filter(|t| t.id == *id) {
                        t.done = false;
                    }
                }
            }
            Place::Draft => rest.draft = Draft::default(),
            Place::DraftError => rest.show_draft_error = false,
            Place::Request(id) => {
                rest.pending.remove(id);
            }
            Place::NextRequest => rest.next_request = 0,
            Place::Banner => rest.banner = None,
            Place::LastChange => rest.last_change = 0,
        }
    }
    rest
}

/// The frame check behind every `U…` property: the model is equal before and after once the
/// footprint's places are blanked out in both, and every effect returned is one the footprint
/// lists, no more often than it lists it.
///
/// * U1 – Opening the screen or refreshing changes only the list (it may start loading) and
///   starts at most one list request.
/// * U2 – Typing changes only the draft and whether its error is shown, and asks for nothing.
/// * U3 – Pressing "add" changes only the draft and its error, and starts at most one create
///   request, with exactly what was typed and this press's key.
/// * U4 – Ticking a todo changes nothing but starting at most one completion request for it.
/// * U5 – A list response changes only that request (no longer pending), the list and the
///   banner, and asks for nothing (a stale list answer: U11).
/// * U6 – A create response changes only that request and the banner; a successful one also
///   records the confirmed change and starts at most one list reload (the list may show its
///   spinner).
/// * U7 – A completion response changes only that request and the banner, and a successful one
///   also that todo's status and the record of the confirmed change; it asks for nothing.
/// * U8 – A response nobody is waiting for changes nothing and asks for nothing.
/// * U9 – Unticking a todo changes nothing but starting at most one reopen request for it.
/// * U10 – A reopen response changes only that request and the banner, and a successful one
///   also that todo's status and the record of the confirmed change; it asks for nothing.
/// * U11 – A list answer to a request sent before the latest confirmed change changes only that
///   request (no longer pending) and starts at most one list reload; the list and the banner
///   stay as they were.
#[must_use]
pub fn changes_only(
    footprint: &Footprint,
    before: &Model,
    after: &Model,
    effects: &[Effect],
) -> bool {
    let count = |list: &[Effect], e: &Effect| list.iter().filter(|x| *x == e).count();
    outside(before, &footprint.places) == outside(after, &footprint.places)
        && effects
            .iter()
            .all(|e| count(effects, e) <= count(&footprint.effects, e))
}

// ───────────── Reactions: what each kind of event can come to ─────────────
// The model checker records, for every kind of event and every kind of reaction, the shortest
// trace that reaches it. Every combination must be reached somewhere in the explored world, or be
// ruled out here by an `X…` statement that the model checker confirms (it never happens).

/// Every kind of event. A response is told apart by what the server answered.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Input {
    /// The screen opened.
    Started,
    /// Pull-to-refresh or retry.
    RefreshPressed,
    /// The user typed.
    DraftChanged,
    /// The user pressed "add".
    SubmitPressed,
    /// The user ticked a todo.
    CompletePressed,
    /// The user unticked a todo.
    ReopenPressed,
    /// An HTTP call finished with this kind of result.
    Response(Answer),
}

/// What kind of result a response carries.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Answer {
    /// A list of todos.
    Todos,
    /// A todo was created.
    Created,
    /// A todo was completed.
    Completed,
    /// A todo was reopened.
    Reopened,
    /// The call failed (any reason).
    Failed,
}

impl Input {
    /// Every kind of event. (A kind the model checker reaches that is missing here fails the
    /// coverage check.)
    pub const ALL: [Self; 11] = [
        Self::Started,
        Self::RefreshPressed,
        Self::DraftChanged,
        Self::SubmitPressed,
        Self::CompletePressed,
        Self::ReopenPressed,
        Self::Response(Answer::Todos),
        Self::Response(Answer::Created),
        Self::Response(Answer::Completed),
        Self::Response(Answer::Reopened),
        Self::Response(Answer::Failed),
    ];

    /// The kind of `event`. Exhaustive: a new event or result does not compile until it has one.
    #[must_use]
    pub const fn of(event: &Event) -> Self {
        match event {
            Event::Started => Self::Started,
            Event::RefreshPressed => Self::RefreshPressed,
            Event::DraftChanged(_) => Self::DraftChanged,
            Event::SubmitPressed { .. } => Self::SubmitPressed,
            Event::CompletePressed { .. } => Self::CompletePressed,
            Event::ReopenPressed { .. } => Self::ReopenPressed,
            Event::HttpDone { result, .. } => Self::Response(match result {
                ApiResult::Todos(_) => Answer::Todos,
                ApiResult::Created => Answer::Created,
                ApiResult::Completed => Answer::Completed,
                ApiResult::Reopened => Answer::Reopened,
                ApiResult::Failed(_) => Answer::Failed,
            }),
        }
    }
}

/// What an event comes to.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Reaction {
    /// Nothing changes and nothing is asked for.
    Ignored,
    /// The model changes; nothing is asked for.
    Changed,
    /// A call is asked for (the model changes with it: the request is pending).
    Asks(Call),
}

/// What kind of call an effect asks for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Call {
    /// Load the list.
    List,
    /// Create a todo.
    Create,
    /// Complete a todo.
    Complete,
    /// Reopen a todo.
    Reopen,
}

impl Reaction {
    /// Every kind of reaction.
    pub const ALL: [Self; 6] = [
        Self::Ignored,
        Self::Changed,
        Self::Asks(Call::List),
        Self::Asks(Call::Create),
        Self::Asks(Call::Complete),
        Self::Asks(Call::Reopen),
    ];

    /// What `update` did: the first call it asked for, or whether the model changed.
    #[must_use]
    pub fn of(before: &Model, after: &Model, effects: &[Effect]) -> Self {
        match calls(effects).next() {
            Some(ApiCall::ListTodos) => Self::Asks(Call::List),
            Some(ApiCall::CreateTodo { .. }) => Self::Asks(Call::Create),
            Some(ApiCall::CompleteTodo { .. }) => Self::Asks(Call::Complete),
            Some(ApiCall::ReopenTodo { .. }) => Self::Asks(Call::Reopen),
            None if before == after => Self::Ignored,
            None => Self::Changed,
        }
    }
}

/// X1 – Typing asks for nothing (U2).
const X1: &str = "X1 typing_asks_for_nothing";
/// X2 – Opening the screen or refreshing either asks for the list or does nothing at all (when a
/// list load is already running).
const X2: &str = "X2 loading_asks_for_the_list_or_nothing";
/// X3 – Pressing "add" asks for nothing but a create.
const X3: &str = "X3 add_asks_only_for_a_create";
/// X4 – Ticking a todo either asks for its completion or does nothing at all; unticking one either
/// asks for its reopen or does nothing at all.
const X4: &str = "X4 ticking_asks_for_its_change_or_nothing";
/// X5 – A response asks for nothing, except a successful create and a stale list (F13), which
/// ask for the list.
const X5: &str = "X5 only_a_created_todo_or_a_stale_list_reloads_the_list";

/// What a kind of event can never come to, by its `X…` statement; `None`: it can, and the model
/// checker must reach it. Exhaustive, without a catch-all: a new event or result does not compile
/// until every combination with it is decided here.
#[must_use]
pub const fn ruled_out(input: Input, reaction: Reaction) -> Option<&'static str> {
    use Answer::{Completed, Created, Failed, Reopened, Todos};
    use Call::{Complete, Create, List, Reopen};
    use Input::{
        CompletePressed, DraftChanged, RefreshPressed, ReopenPressed, Response, Started,
        SubmitPressed,
    };
    use Reaction::{Asks, Changed, Ignored};
    match (input, reaction) {
        (Started | RefreshPressed, Ignored | Asks(List))
        | (
            DraftChanged | Response(Todos | Created | Completed | Reopened | Failed),
            Ignored | Changed,
        )
        | (SubmitPressed, Ignored | Changed | Asks(Create))
        | (CompletePressed, Ignored | Asks(Complete))
        | (ReopenPressed, Ignored | Asks(Reopen))
        | (Response(Created | Todos), Asks(List)) => None,
        (DraftChanged, Asks(List | Create | Complete | Reopen)) => Some(X1),
        (Started | RefreshPressed, Changed | Asks(Create | Complete | Reopen)) => Some(X2),
        (SubmitPressed, Asks(List | Complete | Reopen)) => Some(X3),
        (CompletePressed, Changed | Asks(List | Create | Reopen))
        | (ReopenPressed, Changed | Asks(List | Create | Complete)) => Some(X4),
        (Response(Completed | Reopened | Failed), Asks(List | Create | Complete | Reopen))
        | (Response(Created | Todos), Asks(Create | Complete | Reopen)) => Some(X5),
    }
}

// ───────────── Answered questions ─────────────

/// Behaviour the spec allows that may not be intended, asked as a yes/no question (the catalogue
/// prints the open ones) and answered "intended" by the user. An answer "not intended" becomes a
/// property instead.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Intended {
    /// The question's key, as the catalogue prints it (e.g. `"order List+Complete"`).
    pub question: &'static str,
    /// The user's answer, in plain words: why it is intended.
    pub answer: &'static str,
}

/// Every question answered "intended". The catalogue lists these as answered, and fails on a note
/// whose question no longer comes up (the behaviour changed: the note is stale).
pub const INTENDED: &[Intended] = &[
    Intended {
        question: "ignored opening the screen",
        answer: "A list load is already running in the background and brings the current list; \
                 a second one would ask for the same. That nothing on screen shows the \
                 background load is accepted.",
    },
    Intended {
        question: "ignored refreshing",
        answer: "A list load is already running in the background and brings the current list; \
                 a second one would ask for the same. That nothing on screen shows the \
                 background load is accepted.",
    },
];

// ───────────── Everything together ─────────────

/// Judges one step of an implementation. `Err` names the first violated property.
///
/// # Errors
/// The identifier and name of the violated property.
pub fn check_step(update: Update, before: &Model, event: &Event) -> Result<(), &'static str> {
    let (after, effects) = update(before.clone(), event);
    first_violated(&judge_step(before, event, &after, &effects))
}

/// Every property of one step, judged: `after` and `effects` are what an implementation made of
/// `event` on `before`. The step's frame property is judged; every other one in [`FRAMES`] does
/// not apply to it.
#[must_use]
pub fn judge_step(
    before: &Model,
    event: &Event,
    after: &Model,
    effects: &[Effect],
) -> Vec<(Verdict, &'static str)> {
    let frame = footprint(before, event);
    let other_frames = FRAMES
        .iter()
        .filter(|rule| **rule != frame.rule)
        .map(|rule| (Verdict::NotApplicable, *rule));
    let checks: [(Verdict, &'static str); 27] = [
        (pending_ids_issued(after), "I1 pending_ids_issued"),
        (no_duplicate_requests(after), "I2 no_duplicate_requests"),
        (last_change_issued(after), "I3 last_change_issued"),
        (
            confirmations_are_recorded(before, event, after),
            "P9 confirmations_are_recorded",
        ),
        (
            no_stale_list_shown(before, event, after),
            "P10 no_stale_list_shown",
        ),
        (
            stale_list_is_reloaded(before, event, effects),
            "F13 stale_list_is_reloaded",
        ),
        (
            no_double_submit(before, event, effects),
            "P1 no_double_submit",
        ),
        (
            creates_what_user_typed(before, event, effects),
            "P2 creates_what_user_typed",
        ),
        (
            effects_are_tracked(before, after, effects),
            "P4 effects_are_tracked",
        ),
        (
            button_tells_the_truth(before, event, effects),
            "P5 button_tells_the_truth",
        ),
        (
            complete_only_open_todos(before, effects),
            "P6 complete_only_open_todos",
        ),
        (
            reopen_only_done_todos(before, effects),
            "P8 reopen_only_done_todos",
        ),
        (
            submit_works(before, event, after, effects),
            "F1 submit_works",
        ),
        (
            invalid_submit_explains(before, event, after, effects),
            "F2 invalid_submit_explains",
        ),
        (list_is_shown(before, event, after), "F3 list_is_shown"),
        (
            create_refreshes(before, event, after),
            "F4 create_refreshes",
        ),
        (start_loads(before, event, effects), "F5 start_loads"),
        (
            failures_are_shown(before, event, after),
            "F6 failures_are_shown",
        ),
        (loaded_data_is_kept(before, after), "P7 loaded_data_is_kept"),
        (complete_works(before, event, effects), "F7 complete_works"),
        (
            completion_marks_its_todo(before, event, after),
            "F8 completion_marks_its_todo",
        ),
        (reopen_works(before, event, effects), "F11 reopen_works"),
        (
            reopen_marks_its_todo(before, event, after),
            "F12 reopen_marks_its_todo",
        ),
        (
            first_load_shows_spinner(before, after, effects),
            "F9 first_load_shows_spinner",
        ),
        (
            failed_load_stops_spinner(before, event, after),
            "F10 failed_load_stops_spinner",
        ),
        (
            Verdict::of(changes_only(&frame, before, after, effects)),
            frame.rule,
        ),
        // Last: a wrong effect is named by its frame rule first.
        (
            requests_use_one_id_each(before, after, effects),
            "F14 requests_use_one_id_each",
        ),
    ];
    checks.into_iter().chain(other_frames).collect()
}
