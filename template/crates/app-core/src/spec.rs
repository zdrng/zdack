//! # THE SPECIFICATION (app)
//!
//! The only file a human has to read and approve. Changing it requires the user's
//! explicit approval (enforced by the zdack hooks).
//!
//! * `I…` invariants – hold in every reachable state
//! * `P…` safety     – nothing bad happens
//! * `F…` progress   – the intended thing actually happens

use crate::model::{ApiCall, ApiResult, Effect, Event, Model, Pending, Remote};
use crate::view::view;
use alloc::vec::Vec;
use domain::{Title, Untrusted};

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

/// P3 – A response nobody is waiting for changes nothing.
#[must_use]
pub fn stale_responses_ignored(
    before: &Model,
    event: &Event,
    after: &Model,
    effects: &[Effect],
) -> bool {
    match event {
        Event::HttpDone { id, .. } if !before.pending.contains_key(id) => {
            before == after && effects.is_empty()
        }
        Event::HttpDone { .. }
        | Event::Started
        | Event::RefreshPressed
        | Event::DraftChanged(_)
        | Event::SubmitPressed { .. }
        | Event::CompletePressed { .. } => true,
    }
}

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

/// F8 – A successful completion marks exactly that todo as done and nothing else.
#[must_use]
pub fn completion_marks_only_its_todo(before: &Model, event: &Event, after: &Model) -> bool {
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
    let (Remote::Loaded(old), Remote::Loaded(new)) = (&before.todos, &after.todos) else {
        return true;
    };
    old.len() == new.len()
        && old.iter().zip(new.iter()).all(|(o, n)| {
            o.id == n.id && o.title == n.title && n.done == (o.done || o.id == *target)
        })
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

// ───────────── Everything together ─────────────

/// Judges one step of an implementation. `Err` names the first violated property.
///
/// # Errors
/// The identifier and name of the violated property.
pub fn check_step(update: Update, before: &Model, event: &Event) -> Result<(), &'static str> {
    let (after, effects) = update(before.clone(), event);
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
            stale_responses_ignored(before, event, &after, &effects),
            "P3 stale_responses_ignored",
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
            completion_marks_only_its_todo(before, event, &after),
            "F8 completion_marks_only_its_todo",
        ),
        (
            first_load_shows_spinner(before, &after, &effects),
            "F9 first_load_shows_spinner",
        ),
        (
            failed_load_stops_spinner(before, event, &after),
            "F10 failed_load_stops_spinner",
        ),
    ];
    match checks.iter().find(|(ok, _)| !ok) {
        Some((_, name)) => Err(name),
        None => Ok(()),
    }
}
