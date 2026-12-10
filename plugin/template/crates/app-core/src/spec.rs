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

use crate::model::{ApiCall, ApiResult, Draft, Effect, Event, Model, Pending, Remote, RequestId};
use crate::view::view;
use alloc::vec;
use alloc::vec::Vec;
use domain::{Title, TodoId, Untrusted};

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
pub fn pending_ids_issued(m: &Model) -> bool {
    m.pending.keys().all(|id| id.get() < m.next_request)
}

/// I2 – At most one list load, one create and one completion per todo are in flight.
#[must_use]
pub fn no_duplicate_requests(m: &Model) -> bool {
    let count = |kind: Pending| m.pending.values().filter(|p| **p == kind).count();
    count(Pending::List) <= 1
        && count(Pending::Create) <= 1
        && m.pending.values().all(|p| count(*p) <= 1)
}

// ───────────── Safety ─────────────

/// P1 – No double submit: while a create is in flight, "add" does nothing.
#[must_use]
pub fn no_double_submit(before: &Model, event: &Event, effects: &[Effect]) -> bool {
    !(matches!(event, Event::SubmitPressed { .. }) && before.is_pending(Pending::Create))
        || effects.is_empty()
}

/// P2 – A created todo has exactly the title the user typed (and the key of this press).
#[must_use]
pub fn creates_what_user_typed(before: &Model, event: &Event, effects: &[Effect]) -> bool {
    calls(effects).all(|c| match c {
        ApiCall::CreateTodo { title, key } => {
            Some(title) == draft_title(before).as_ref()
                && matches!(event, Event::SubmitPressed { key: k } if k == key)
        }
        ApiCall::ListTodos | ApiCall::CompleteTodo { .. } => true,
    })
}

// P3 ("a response nobody is waiting for changes nothing") is the frame property U8 below.

/// P4 – Every effect gets a fresh ID that the app then waits for, with the matching purpose.
#[must_use]
pub fn effects_are_tracked(before: &Model, after: &Model, effects: &[Effect]) -> bool {
    effects.iter().all(|e| match e {
        Effect::Http { id, call } => {
            let expected = match call {
                ApiCall::ListTodos => Pending::List,
                ApiCall::CreateTodo { .. } => Pending::Create,
                ApiCall::CompleteTodo { id: todo, .. } => Pending::Complete(*todo),
            };
            !before.pending.contains_key(id) && after.pending.get(id) == Some(&expected)
        }
    })
}

/// P5 – The "add" button tells the truth: enabled exactly when pressing it does something.
#[must_use]
pub fn button_tells_the_truth(before: &Model, event: &Event, effects: &[Effect]) -> bool {
    !matches!(event, Event::SubmitPressed { .. }) || view(before).can_submit != effects.is_empty()
}

/// P6 – Only loaded, open todos can be completed.
#[must_use]
pub fn complete_only_open_todos(before: &Model, effects: &[Effect]) -> bool {
    calls(effects).all(|c| match c {
        ApiCall::CompleteTodo { id, .. } => {
            matches!(&before.todos, Remote::Loaded(items) if items.iter().any(|t| t.id == *id && !t.done))
        }
        ApiCall::ListTodos | ApiCall::CreateTodo { .. } => true,
    })
}

/// P7 – Loaded data is never thrown away: a failed or odd refresh keeps the list on screen.
#[must_use]
pub fn loaded_data_is_kept(before: &Model, after: &Model) -> bool {
    !matches!(before.todos, Remote::Loaded(_)) || matches!(after.todos, Remote::Loaded(_))
}

// ───────────── Progress ─────────────

/// F1 – A valid draft is sent exactly once and the input is cleared.
#[must_use]
pub fn submit_works(before: &Model, event: &Event, after: &Model, effects: &[Effect]) -> bool {
    let Event::SubmitPressed { key } = event else {
        return true;
    };
    let Some(title) = draft_title(before) else {
        return true;
    };
    if before.is_pending(Pending::Create) || before.next_request == u64::MAX {
        return true;
    }
    let creates: Vec<&ApiCall> = calls(effects).collect();
    creates.as_slice() == [&ApiCall::CreateTodo { title, key: *key }]
        && after.draft.as_str().is_empty()
}

/// F2 – An invalid draft is not sent and the user is told why.
#[must_use]
pub fn invalid_submit_explains(
    before: &Model,
    event: &Event,
    after: &Model,
    effects: &[Effect],
) -> bool {
    if !matches!(event, Event::SubmitPressed { .. })
        || before.is_pending(Pending::Create)
        || draft_title(before).is_some()
    {
        return true;
    }
    effects.is_empty() && view(after).draft_error.is_some()
}

/// F3 – A loaded list is shown exactly as received.
#[must_use]
pub fn list_is_shown(before: &Model, event: &Event, after: &Model) -> bool {
    let Event::HttpDone {
        id,
        result: ApiResult::Todos(items),
    } = event
    else {
        return true;
    };
    if before.pending.get(id) != Some(&Pending::List) {
        return true;
    }
    let shown: Vec<_> = view(after)
        .items
        .into_iter()
        .map(|i| (i.id, i.title, i.done))
        .collect();
    let received: Vec<_> = items
        .iter()
        .map(|t| (t.id, t.title.as_str().into(), t.done))
        .collect();
    shown == received
}

/// F4 – After a successful create, the list is reloaded.
#[must_use]
pub fn create_refreshes(before: &Model, event: &Event, after: &Model) -> bool {
    let Event::HttpDone {
        id,
        result: ApiResult::Created,
    } = event
    else {
        return true;
    };
    before.pending.get(id) != Some(&Pending::Create)
        || before.next_request == u64::MAX
        || after.is_pending(Pending::List)
}

/// F5 – Opening the screen loads the list.
#[must_use]
pub fn start_loads(before: &Model, event: &Event, effects: &[Effect]) -> bool {
    if !matches!(event, Event::Started)
        || before.is_pending(Pending::List)
        || before.next_request == u64::MAX
    {
        return true;
    }
    calls(effects).any(|c| *c == ApiCall::ListTodos)
}

/// F6 – A failure is shown to the user.
#[must_use]
pub fn failures_are_shown(before: &Model, event: &Event, after: &Model) -> bool {
    let Event::HttpDone {
        id,
        result: ApiResult::Failed(f),
    } = event
    else {
        return true;
    };
    !before.pending.contains_key(id) || view(after).banner == Some(*f)
}

/// F7 – Ticking a loaded, open todo sends exactly one completion with this press's key.
#[must_use]
pub fn complete_works(before: &Model, event: &Event, effects: &[Effect]) -> bool {
    let Event::CompletePressed { id, key } = event else {
        return true;
    };
    let open = matches!(&before.todos, Remote::Loaded(items) if items.iter().any(|t| t.id == *id && !t.done));
    if !open || before.is_pending(Pending::Complete(*id)) || before.next_request == u64::MAX {
        return true;
    }
    let sent: Vec<&ApiCall> = calls(effects).collect();
    sent.as_slice() == [&ApiCall::CompleteTodo { id: *id, key: *key }]
}

/// F8 – A successful completion marks that todo as done in the loaded list. (That it changes
/// nothing else is its frame, U7.)
#[must_use]
pub fn completion_marks_its_todo(before: &Model, event: &Event, after: &Model) -> bool {
    let Event::HttpDone {
        id,
        result: ApiResult::Completed,
    } = event
    else {
        return true;
    };
    let Some(Pending::Complete(target)) = before.pending.get(id) else {
        return true;
    };
    let Remote::Loaded(old) = &before.todos else {
        return true;
    };
    !old.iter().any(|t| t.id == *target)
        || matches!(&after.todos, Remote::Loaded(new)
            if new.iter().filter(|t| t.id == *target).all(|t| t.done)
                && new.iter().any(|t| t.id == *target))
}

/// F9 – While the first load is running, the screen shows a spinner.
#[must_use]
pub fn first_load_shows_spinner(before: &Model, after: &Model, effects: &[Effect]) -> bool {
    let loads = calls(effects).any(|c| *c == ApiCall::ListTodos);
    !loads || matches!(before.todos, Remote::Loaded(_)) || view(after).loading
}

/// F10 – A failed first load stops the spinner and explains why.
#[must_use]
pub fn failed_load_stops_spinner(before: &Model, event: &Event, after: &Model) -> bool {
    let Event::HttpDone { id, result } = event else {
        return true;
    };
    if before.pending.get(id) != Some(&Pending::List) || matches!(result, ApiResult::Todos(_)) {
        return true;
    }
    matches!(before.todos, Remote::Loaded(_))
        || (!view(after).loading && view(after).banner.is_some())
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
}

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
            rule: "U1 loading_changes_only_the_list",
            places: vec![Place::List, Place::Request(next), Place::NextRequest],
            effects: vec![request(ApiCall::ListTodos)],
        },
        Event::DraftChanged(_) => Footprint {
            rule: "U2 typing_changes_only_the_draft",
            places: vec![Place::Draft, Place::DraftError],
            effects: vec![],
        },
        Event::SubmitPressed { key } => Footprint {
            rule: "U3 submitting_changes_only_the_draft",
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
            rule: "U4 ticking_changes_only_its_request",
            places: vec![Place::Request(next), Place::NextRequest],
            effects: vec![request(ApiCall::CompleteTodo { id: *id, key: *key })],
        },
        Event::HttpDone { id, result } => {
            let done = Place::Request(*id);
            match before.pending.get(id) {
                Some(Pending::List) => Footprint {
                    rule: "U5 list_response_changes_only_the_list",
                    places: vec![done, Place::List, Place::Banner],
                    effects: vec![],
                },
                Some(Pending::Create) if matches!(result, ApiResult::Created) => Footprint {
                    rule: "U6 create_response_changes_only_the_banner",
                    places: vec![
                        done,
                        Place::Banner,
                        Place::List,
                        Place::Request(next),
                        Place::NextRequest,
                    ],
                    effects: vec![request(ApiCall::ListTodos)],
                },
                Some(Pending::Create) => Footprint {
                    rule: "U6 create_response_changes_only_the_banner",
                    places: vec![done, Place::Banner],
                    effects: vec![],
                },
                Some(Pending::Complete(todo)) => Footprint {
                    rule: "U7 completion_response_changes_only_its_todo",
                    places: if matches!(result, ApiResult::Completed) {
                        vec![done, Place::Done(*todo), Place::Banner]
                    } else {
                        vec![done, Place::Banner]
                    },
                    effects: vec![],
                },
                None => Footprint {
                    rule: "U8 stale_response_changes_nothing",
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
///   banner, and asks for nothing.
/// * U6 – A create response changes only that request and the banner; a successful one also
///   starts at most one list reload (the list may show its spinner).
/// * U7 – A completion response changes only that request and the banner, and a successful one
///   also that todo's status; it asks for nothing.
/// * U8 – A response nobody is waiting for changes nothing and asks for nothing.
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

// ───────────── Everything together ─────────────

/// Judges one step of an implementation. `Err` names the first violated property.
///
/// # Errors
/// The identifier and name of the violated property.
pub fn check_step(update: Update, before: &Model, event: &Event) -> Result<(), &'static str> {
    let (after, effects) = update(before.clone(), event);
    let frame = footprint(before, event);
    let checks: [(bool, &'static str); 19] = [
        (pending_ids_issued(&after), "I1 pending_ids_issued"),
        (no_duplicate_requests(&after), "I2 no_duplicate_requests"),
        (
            no_double_submit(before, event, &effects),
            "P1 no_double_submit",
        ),
        (
            creates_what_user_typed(before, event, &effects),
            "P2 creates_what_user_typed",
        ),
        (
            effects_are_tracked(before, &after, &effects),
            "P4 effects_are_tracked",
        ),
        (
            button_tells_the_truth(before, event, &effects),
            "P5 button_tells_the_truth",
        ),
        (
            complete_only_open_todos(before, &effects),
            "P6 complete_only_open_todos",
        ),
        (
            submit_works(before, event, &after, &effects),
            "F1 submit_works",
        ),
        (
            invalid_submit_explains(before, event, &after, &effects),
            "F2 invalid_submit_explains",
        ),
        (list_is_shown(before, event, &after), "F3 list_is_shown"),
        (
            create_refreshes(before, event, &after),
            "F4 create_refreshes",
        ),
        (start_loads(before, event, &effects), "F5 start_loads"),
        (
            failures_are_shown(before, event, &after),
            "F6 failures_are_shown",
        ),
        (
            loaded_data_is_kept(before, &after),
            "P7 loaded_data_is_kept",
        ),
        (complete_works(before, event, &effects), "F7 complete_works"),
        (
            completion_marks_its_todo(before, event, &after),
            "F8 completion_marks_its_todo",
        ),
        (
            first_load_shows_spinner(before, &after, &effects),
            "F9 first_load_shows_spinner",
        ),
        (
            failed_load_stops_spinner(before, event, &after),
            "F10 failed_load_stops_spinner",
        ),
        (changes_only(&frame, before, &after, &effects), frame.rule),
    ];
    match checks.iter().find(|(ok, _)| !ok) {
        Some((_, name)) => Err(name),
        None => Ok(()),
    }
}
