//! The app's state, its inputs (events) and its outputs (effects).

use crate::model::ApiFailure::Protocol;
use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::vec::Vec;
use domain::{FromUntrusted, IdempotencyKey, Title, TodoId};

/// Text exactly as the user typed it, capped at [`Draft::MAX_CHARS`].
/// Any text is a valid draft; whether it is a valid [`Title`] is decided on submit.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Draft(String);

impl Draft {
    /// Hard cap so a pasted novel cannot exhaust memory.
    pub const MAX_CHARS: usize = 10_000;

    /// The text, for display.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl FromUntrusted<String> for Draft {
    type Error = core::convert::Infallible;

    fn from_untrusted(raw: String) -> Result<Self, Self::Error> {
        Ok(Self(raw.chars().take(Self::MAX_CHARS).collect()))
    }
}

/// Identity of one HTTP call, so responses can be matched to requests.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct RequestId(u64);

impl RequestId {
    /// Wraps a raw value (used by shells to echo the ID back).
    #[must_use]
    pub const fn from_raw(raw: u64) -> Self {
        Self(raw)
    }

    /// The raw value.
    #[must_use]
    pub const fn get(self) -> u64 {
        self.0
    }

    /// Whether this request was sent before the moment the request counter stood at `counter`:
    /// IDs are issued in order, so exactly the lower ones were.
    #[must_use]
    pub const fn sent_before(self, counter: u64) -> bool {
        self.0 < counter
    }
}

/// A todo as the app knows it.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct TodoItem {
    /// Server-assigned ID.
    pub id: TodoId,
    /// Title (parsed when the response arrived).
    pub title: Title,
    /// Done?
    pub done: bool,
}

/// Data that comes from the server. No `is_loading` + `error` + `data` flags that can disagree.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Remote<T> {
    /// Never requested.
    #[default]
    NotAsked,
    /// First request in flight, nothing to show yet.
    Loading,
    /// Data available.
    Loaded(T),
    /// The last request failed and there is no data.
    Failed(ApiFailure),
}

/// Why an API call failed, as far as the app cares.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum ApiFailure {
    /// No connection or timeout.
    Network,
    /// Not logged in.
    Unauthorized,
    /// The target does not exist (or is not ours).
    NotFound,
    /// The server rejected the input.
    Rejected,
    /// Anything else on the server side.
    Server,
    /// The response did not match the request.
    Protocol,
}

/// What the app asks the shell to do. Data, not a function call.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum ApiCall {
    /// `GET /todos`
    ListTodos,
    /// `POST /todos` – the title is a `Title`, so it is valid by construction.
    CreateTodo {
        /// Title.
        title: Title,
        /// Same key on every retry.
        key: IdempotencyKey,
    },
    /// `POST /todos/{id}/complete`
    CompleteTodo {
        /// Target.
        id: TodoId,
        /// Same key on every retry.
        key: IdempotencyKey,
    },
    /// `POST /todos/{id}/reopen`
    ReopenTodo {
        /// Target.
        id: TodoId,
        /// Same key on every retry.
        key: IdempotencyKey,
    },
}

/// Side effects requested by `update`. The shell executes them and reports back.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Effect {
    /// Perform an HTTP call and answer with [`Event::HttpDone`] carrying the same `id`.
    Http {
        /// Correlation ID.
        id: RequestId,
        /// What to call.
        call: ApiCall,
    },
}

/// The outcome of an HTTP call, already parsed by the shell.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum ApiResult {
    /// Response to `ListTodos`.
    Todos(Vec<TodoItem>),
    /// Response to `CreateTodo` (also for a retry, which gets the original answer).
    Created,
    /// Response to `CompleteTodo`.
    Completed,
    /// Response to `ReopenTodo`.
    Reopened,
    /// The call failed.
    Failed(ApiFailure),
}

/// Everything that can happen to the app.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    /// The screen opened.
    Started,
    /// Pull-to-refresh or retry.
    RefreshPressed,
    /// The user typed. Raw text from the UI is untrusted.
    DraftChanged(domain::Untrusted<String>),
    /// The user pressed "add". The shell supplies a fresh random key per press.
    SubmitPressed {
        /// Fresh idempotency key.
        key: IdempotencyKey,
    },
    /// The user ticked a todo.
    CompletePressed {
        /// Target.
        id: TodoId,
        /// Fresh idempotency key.
        key: IdempotencyKey,
    },
    /// The user unticked a done todo.
    ReopenPressed {
        /// Target.
        id: TodoId,
        /// Fresh idempotency key.
        key: IdempotencyKey,
    },
    /// An HTTP call finished.
    HttpDone {
        /// The `id` of the effect that started it.
        id: RequestId,
        /// Parsed result.
        result: ApiResult,
    },
}

/// What a request in flight was for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Pending {
    /// Loading the list.
    List,
    /// Creating a todo.
    Create,
    /// Completing this todo.
    Complete(TodoId),
    /// Reopening this todo.
    Reopen(TodoId),
}

/// The entire app state. Fields are crate-private: shells only see the `ViewModel`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Model {
    pub(crate) todos: Remote<Vec<TodoItem>>,
    pub(crate) draft: Draft,
    /// Set when the user submitted an invalid draft; cleared when they type again.
    pub(crate) show_draft_error: bool,
    pub(crate) pending: BTreeMap<RequestId, Pending>,
    pub(crate) next_request: u64,
    /// The request counter when the app last confirmed a change (a create, a completion or a
    /// reopen): every request with a lower ID was sent before that change, so a list it brings
    /// may not contain it (stale).
    pub(crate) last_change: u64,
    pub(crate) banner: Option<ApiFailure>,
}

impl Model {
    /// Whether a request of this kind is in flight.
    #[must_use]
    pub fn is_pending(&self, kind: Pending) -> bool {
        self.pending.values().any(|p| *p == kind)
    }

    /// Whether a change of this todo's status (a completion or a reopen) is in flight.
    #[must_use]
    pub fn is_changing(&self, id: TodoId) -> bool {
        self.is_pending(Pending::Complete(id)) || self.is_pending(Pending::Reopen(id))
    }

    /// Whether this todo is loaded and its status is `done`.
    #[must_use]
    pub(crate) fn has_loaded(&self, id: TodoId, done: bool) -> bool {
        matches!(&self.todos, Remote::Loaded(items) if items.iter().any(|t| t.id == id && t.done == done))
    }
}

/// Maps an unexpected response kind to a protocol failure.
pub(crate) const PROTOCOL_ERROR: ApiFailure = Protocol;
