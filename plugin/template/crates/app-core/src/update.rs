//! `update(Model, Event) -> (Model, Vec<Effect>)`: pure, total, panic-free.

use crate::model::{
    ApiCall, ApiResult, Effect, Event, Model, PROTOCOL_ERROR, Pending, Remote, RequestId,
};
use alloc::vec;
use alloc::vec::Vec;
use domain::{Title, TodoId, Untrusted};

/// Handles one event.
#[must_use]
pub fn update(mut m: Model, event: &Event) -> (Model, Vec<Effect>) {
    let effects = match event {
        Event::Started | Event::RefreshPressed => load_list(&mut m),
        Event::DraftChanged(raw) => {
            match raw.clone().parse() {
                Ok(draft) => m.draft = draft,
                Err(never) => match never {},
            }
            m.show_draft_error = false;
            vec![]
        }
        Event::SubmitPressed { key } => {
            if m.is_pending(Pending::Create) {
                return (m, vec![]); // no double submit
            }
            if let Ok(title) = Untrusted::new(m.draft.as_str().into()).parse::<Title>() {
                let effects = start(
                    &mut m,
                    Pending::Create,
                    ApiCall::CreateTodo { title, key: *key },
                );
                if !effects.is_empty() {
                    m.draft = crate::model::Draft::default();
                    m.show_draft_error = false;
                }
                effects
            } else {
                m.show_draft_error = true;
                vec![]
            }
        }
        Event::CompletePressed { id, key } => {
            if m.has_loaded(*id, false) && !m.is_changing(*id) {
                start(
                    &mut m,
                    Pending::Complete(*id),
                    ApiCall::CompleteTodo { id: *id, key: *key },
                )
            } else {
                vec![]
            }
        }
        Event::ReopenPressed { id, key } => {
            if m.has_loaded(*id, true) && !m.is_changing(*id) {
                start(
                    &mut m,
                    Pending::Reopen(*id),
                    ApiCall::ReopenTodo { id: *id, key: *key },
                )
            } else {
                vec![]
            }
        }
        Event::HttpDone { id, result } => match m.pending.remove(id) {
            None => vec![], // stale or unknown response: ignore
            Some(kind) => finish(&mut m, kind, result),
        },
    };
    (m, effects)
}

/// Starts the list request unless one is already running.
fn load_list(m: &mut Model) -> Vec<Effect> {
    if m.is_pending(Pending::List) {
        return vec![];
    }
    let effects = start(m, Pending::List, ApiCall::ListTodos);
    if !effects.is_empty() && !matches!(m.todos, Remote::Loaded(_)) {
        m.todos = Remote::Loading;
    }
    effects
}

/// The ID the next request receives and the counter after it, or `None` when every ID is
/// taken. `u64::MAX` is never issued: no counter value would be left above it (I1).
pub(crate) fn issue_request(next_request: u64) -> Option<(RequestId, u64)> {
    next_request
        .checked_add(1)
        .map(|after| (RequestId::from_raw(next_request), after))
}

/// Registers a pending request and returns its effect. No effect if IDs are exhausted.
fn start(m: &mut Model, kind: Pending, call: ApiCall) -> Vec<Effect> {
    let Some((id, next)) = issue_request(m.next_request) else {
        return vec![];
    };
    m.next_request = next;
    m.pending.insert(id, kind);
    vec![Effect::Http { id, call }]
}

/// A confirmed status change: this todo is `done` (or open) in the loaded list, and the banner
/// goes.
fn mark(m: &mut Model, id: TodoId, done: bool) {
    if let Remote::Loaded(items) = &mut m.todos {
        for t in items.iter_mut().filter(|t| t.id == id) {
            t.done = done;
        }
    }
    m.banner = None;
}

fn finish(m: &mut Model, kind: Pending, result: &ApiResult) -> Vec<Effect> {
    match (kind, result) {
        (Pending::List, ApiResult::Todos(items)) => {
            m.todos = Remote::Loaded(items.clone());
            m.banner = None;
            vec![]
        }
        (Pending::Create, ApiResult::Created) => {
            m.banner = None;
            load_list(m)
        }
        (Pending::Complete(id), ApiResult::Completed) => {
            mark(m, id, true);
            vec![]
        }
        (Pending::Reopen(id), ApiResult::Reopened) => {
            mark(m, id, false);
            vec![]
        }
        (
            Pending::List | Pending::Create | Pending::Complete(_) | Pending::Reopen(_),
            ApiResult::Failed(f),
        ) => {
            if kind == Pending::List && !matches!(m.todos, Remote::Loaded(_)) {
                m.todos = Remote::Failed(*f);
            }
            m.banner = Some(*f);
            vec![]
        }
        (
            Pending::List | Pending::Create | Pending::Complete(_) | Pending::Reopen(_),
            ApiResult::Todos(_) | ApiResult::Created | ApiResult::Completed | ApiResult::Reopened,
        ) => {
            if kind == Pending::List && !matches!(m.todos, Remote::Loaded(_)) {
                m.todos = Remote::Failed(PROTOCOL_ERROR);
            }
            m.banner = Some(PROTOCOL_ERROR);
            vec![]
        }
    }
}
