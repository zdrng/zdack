//! # bindings – the bridge between `app-core` and UI shells
//!
//! Two front ends over the same types and the same translation:
//! - feature `uniffi` (default): `UniFFI` generates Kotlin (Android) and Swift (iOS) from the
//!   types below; [`App`] holds the model in a mutex.
//! - feature `web`: `wasm-bindgen` exports `web::WebApp` to JavaScript, and `tsify` emits the
//!   same types as TypeScript (`references/shell-web.md`).
//!
//! This crate is part of the SHELL: it translates between plain records and the core's strict
//! types. It makes no decisions.
//!
//! The protocol is always the same:
//!   1. the UI sends a `UiEvent` to `App::dispatch`
//!   2. it receives an `Update`: the new `Screen` to draw and `HttpEffect`s to execute
//!   3. it executes each effect and sends the result back as `UiEvent::HttpDone`

use app_core::{
    ApiCall, ApiFailure, ApiResult, Effect, Event, ItemView, Model, RequestId, TodoItem, ViewModel,
};
use domain::{IdempotencyKey, Title, TitleError, TodoId, Untrusted};
use std::fmt;
#[cfg(feature = "uniffi")]
use std::sync::{Arc, Mutex, PoisonError};

#[cfg(feature = "uniffi")]
uniffi::setup_scaffolding!();

#[cfg(feature = "web")]
pub mod web;

// ─────────────── FFI types (plain data) ───────────────

/// One row of the list.
#[derive(Debug, Clone)]
#[cfg_attr(feature = "uniffi", derive(uniffi::Record))]
#[cfg_attr(
    feature = "web",
    derive(serde::Serialize, serde::Deserialize, tsify::Tsify),
    serde(rename_all = "camelCase")
)]
pub struct TodoRow {
    /// Pass back in `CompletePressed` (ticked) or `ReopenPressed` (unticked).
    pub id: u32,
    /// Display text.
    pub title: String,
    /// Checked?
    pub done: bool,
    /// A completion or reopen is in flight: disable the checkbox.
    pub changing: bool,
}

/// Why the draft cannot be submitted.
#[derive(Debug, Clone, Copy)]
#[cfg_attr(feature = "uniffi", derive(uniffi::Enum))]
#[cfg_attr(
    feature = "web",
    derive(serde::Serialize, serde::Deserialize, tsify::Tsify)
)]
pub enum TitleProblem {
    /// Empty or whitespace only.
    Empty,
    /// Too long.
    TooLong,
}

/// Why a call failed.
#[derive(Debug, Clone, Copy)]
#[cfg_attr(feature = "uniffi", derive(uniffi::Enum))]
#[cfg_attr(
    feature = "web",
    derive(serde::Serialize, serde::Deserialize, tsify::Tsify)
)]
pub enum Failure {
    /// No connection or timeout.
    Network,
    /// Not logged in.
    Unauthorized,
    /// Not found.
    NotFound,
    /// Input rejected.
    Rejected,
    /// Server error.
    Server,
    /// Response did not match the request.
    Protocol,
}

/// Everything the UI needs to draw. Nothing it could misuse.
#[derive(Debug, Clone)]
#[cfg_attr(feature = "uniffi", derive(uniffi::Record))]
#[cfg_attr(
    feature = "web",
    derive(serde::Serialize, serde::Deserialize, tsify::Tsify),
    serde(rename_all = "camelCase")
)]
pub struct Screen {
    /// Rows.
    pub items: Vec<TodoRow>,
    /// Show a full-screen spinner.
    pub loading: bool,
    /// The input field's text.
    pub draft: String,
    /// Inline error under the input field.
    pub draft_error: Option<TitleProblem>,
    /// Whether the "add" button is enabled.
    pub can_submit: bool,
    /// Error banner.
    pub banner: Option<Failure>,
}

/// An HTTP call to perform.
#[derive(Debug, Clone)]
#[cfg_attr(feature = "uniffi", derive(uniffi::Enum))]
#[cfg_attr(
    feature = "web",
    derive(serde::Serialize, serde::Deserialize, tsify::Tsify),
    serde(tag = "type")
)]
pub enum Call {
    /// `GET /todos`
    ListTodos,
    #[cfg_attr(feature = "web", serde(rename_all = "camelCase"))]
    /// `POST /todos` with header `Idempotency-Key`.
    CreateTodo {
        /// Valid title.
        title: String,
        /// Send as `Idempotency-Key` header.
        idempotency_key: String,
    },
    #[cfg_attr(feature = "web", serde(rename_all = "camelCase"))]
    /// `POST /todos/{id}/complete` with header `Idempotency-Key`.
    CompleteTodo {
        /// Target.
        id: u32,
        /// Send as `Idempotency-Key` header.
        idempotency_key: String,
    },
    #[cfg_attr(feature = "web", serde(rename_all = "camelCase"))]
    /// `POST /todos/{id}/reopen` with header `Idempotency-Key`.
    ReopenTodo {
        /// Target.
        id: u32,
        /// Send as `Idempotency-Key` header.
        idempotency_key: String,
    },
}

/// An effect the UI must execute, then answer with `UiEvent::HttpDone { request_id, .. }`.
#[derive(Debug, Clone)]
#[cfg_attr(feature = "uniffi", derive(uniffi::Record))]
#[cfg_attr(
    feature = "web",
    derive(serde::Serialize, serde::Deserialize, tsify::Tsify),
    serde(rename_all = "camelCase")
)]
pub struct HttpEffect {
    /// Echo this back.
    #[cfg_attr(feature = "web", tsify(type = "bigint"))]
    pub request_id: u64,
    /// What to call.
    pub call: Call,
}

/// A todo as received from the server (not yet validated).
#[derive(Debug, Clone)]
#[cfg_attr(feature = "uniffi", derive(uniffi::Record))]
#[cfg_attr(
    feature = "web",
    derive(serde::Serialize, serde::Deserialize, tsify::Tsify),
    serde(rename_all = "camelCase")
)]
pub struct ServerTodo {
    /// ID.
    pub id: u32,
    /// Title, validated by the bridge.
    pub title: String,
    /// Done?
    pub done: bool,
}

/// The result of an HTTP call.
#[derive(Debug, Clone)]
#[cfg_attr(feature = "uniffi", derive(uniffi::Enum))]
#[cfg_attr(
    feature = "web",
    derive(serde::Serialize, serde::Deserialize, tsify::Tsify),
    serde(tag = "type")
)]
pub enum CallResult {
    /// Body of `GET /todos`.
    Todos {
        /// Items.
        items: Vec<ServerTodo>,
    },
    /// `POST /todos` succeeded (201, a retry too: it gets the original answer).
    Created,
    /// `POST /todos/{id}/complete` succeeded.
    Completed,
    /// `POST /todos/{id}/reopen` succeeded.
    Reopened,
    /// The call failed.
    Failed {
        /// Why.
        failure: Failure,
    },
}

/// Everything the UI can report.
#[derive(Debug, Clone)]
#[cfg_attr(feature = "uniffi", derive(uniffi::Enum))]
#[cfg_attr(
    feature = "web",
    derive(serde::Serialize, serde::Deserialize, tsify::Tsify),
    serde(tag = "type")
)]
pub enum UiEvent {
    /// Screen opened.
    Started,
    /// Pull-to-refresh / retry.
    RefreshPressed,
    /// Text field changed.
    DraftChanged {
        /// Current text.
        text: String,
    },
    #[cfg_attr(feature = "web", serde(rename_all = "camelCase"))]
    /// "Add" pressed. Pass a fresh random UUID per press.
    SubmitPressed {
        /// Fresh UUID.
        idempotency_key: String,
    },
    #[cfg_attr(feature = "web", serde(rename_all = "camelCase"))]
    /// Checkbox ticked. Pass a fresh random UUID per press.
    CompletePressed {
        /// Target.
        id: u32,
        /// Fresh UUID.
        idempotency_key: String,
    },
    #[cfg_attr(feature = "web", serde(rename_all = "camelCase"))]
    /// Checkbox unticked. Pass a fresh random UUID per press.
    ReopenPressed {
        /// Target.
        id: u32,
        /// Fresh UUID.
        idempotency_key: String,
    },
    #[cfg_attr(feature = "web", serde(rename_all = "camelCase"))]
    /// An effect finished.
    HttpDone {
        /// From the effect.
        #[cfg_attr(feature = "web", tsify(type = "bigint"))]
        request_id: u64,
        /// What happened.
        result: CallResult,
    },
}

/// The answer to every event.
#[derive(Debug, Clone)]
#[cfg_attr(feature = "uniffi", derive(uniffi::Record))]
#[cfg_attr(
    feature = "web",
    derive(serde::Serialize, serde::Deserialize, tsify::Tsify),
    serde(rename_all = "camelCase")
)]
pub struct Update {
    /// Draw this.
    pub screen: Screen,
    /// Execute these.
    pub effects: Vec<HttpEffect>,
}

/// Errors in what the UI sent (programming errors in the shell, not user errors).
#[derive(Debug, Clone, Copy)]
#[cfg_attr(feature = "uniffi", derive(uniffi::Error))]
pub enum BridgeError {
    /// The idempotency key is not a UUID / 32 hex digits.
    MalformedKey,
}

impl fmt::Display for BridgeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MalformedKey => f.write_str("idempotency key must be a UUID"),
        }
    }
}

impl std::error::Error for BridgeError {}

// ─────────────── The app object ───────────────

/// The model and the protocol, without FFI. Each front end wraps one.
#[derive(Debug, Default)]
struct Bridge {
    model: Model,
}

impl Bridge {
    /// Feeds one event into the core. A malformed event changes nothing.
    fn dispatch(&mut self, event: UiEvent) -> Result<Update, BridgeError> {
        let event = to_core_event(event)?;
        let (next, effects) = app_core::update(std::mem::take(&mut self.model), &event);
        self.model = next;
        Ok(Update {
            screen: self.screen(),
            effects: effects.iter().map(to_effect).collect(),
        })
    }

    fn screen(&self) -> Screen {
        to_screen(&app_core::view(&self.model))
    }
}

/// One running app. Create once per screen/process and send it every event.
#[cfg(feature = "uniffi")]
#[derive(Debug, uniffi::Object)]
pub struct App {
    bridge: Mutex<Bridge>,
}

#[cfg(feature = "uniffi")]
#[uniffi::export]
impl App {
    /// A fresh app. Send `UiEvent::Started` next.
    #[uniffi::constructor]
    #[must_use]
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            bridge: Mutex::new(Bridge::default()),
        })
    }

    /// Feeds one event into the core.
    ///
    /// # Errors
    /// [`BridgeError::MalformedKey`] if the UI passed a malformed idempotency key.
    pub fn dispatch(&self, event: UiEvent) -> Result<Update, BridgeError> {
        self.bridge
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .dispatch(event)
    }

    /// The current screen, e.g. after a configuration change.
    #[must_use]
    pub fn screen(&self) -> Screen {
        self.bridge
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .screen()
    }
}

// ─────────────── Translation (no decisions) ───────────────

fn key(raw: String) -> Result<IdempotencyKey, BridgeError> {
    Untrusted::new(raw)
        .parse()
        .map_err(|_malformed| BridgeError::MalformedKey)
}

fn todo_id(raw: u32) -> TodoId {
    match Untrusted::new(raw).parse() {
        Ok(id) => id,
        Err(never) => match never {},
    }
}

fn to_core_event(event: UiEvent) -> Result<Event, BridgeError> {
    Ok(match event {
        UiEvent::Started => Event::Started,
        UiEvent::RefreshPressed => Event::RefreshPressed,
        UiEvent::DraftChanged { text } => Event::DraftChanged(Untrusted::new(text)),
        UiEvent::SubmitPressed { idempotency_key } => Event::SubmitPressed {
            key: key(idempotency_key)?,
        },
        UiEvent::CompletePressed {
            id,
            idempotency_key,
        } => Event::CompletePressed {
            id: todo_id(id),
            key: key(idempotency_key)?,
        },
        UiEvent::ReopenPressed {
            id,
            idempotency_key,
        } => Event::ReopenPressed {
            id: todo_id(id),
            key: key(idempotency_key)?,
        },
        UiEvent::HttpDone { request_id, result } => Event::HttpDone {
            id: RequestId::from_raw(request_id),
            result: to_core_result(result),
        },
    })
}

/// Server data is untrusted too: one invalid title turns the response into a protocol failure.
fn to_core_result(result: CallResult) -> ApiResult {
    match result {
        CallResult::Todos { items } => {
            let parsed: Option<Vec<TodoItem>> = items
                .into_iter()
                .map(|t| {
                    let title: Option<Title> = Untrusted::new(t.title).parse().ok();
                    title.map(|title| TodoItem {
                        id: todo_id(t.id),
                        title,
                        done: t.done,
                    })
                })
                .collect();
            parsed.map_or(ApiResult::Failed(ApiFailure::Protocol), ApiResult::Todos)
        }
        CallResult::Created => ApiResult::Created,
        CallResult::Completed => ApiResult::Completed,
        CallResult::Reopened => ApiResult::Reopened,
        CallResult::Failed { failure } => ApiResult::Failed(from_failure(failure)),
    }
}

fn from_failure(f: Failure) -> ApiFailure {
    match f {
        Failure::Network => ApiFailure::Network,
        Failure::Unauthorized => ApiFailure::Unauthorized,
        Failure::NotFound => ApiFailure::NotFound,
        Failure::Rejected => ApiFailure::Rejected,
        Failure::Server => ApiFailure::Server,
        Failure::Protocol => ApiFailure::Protocol,
    }
}

fn to_failure(f: ApiFailure) -> Failure {
    match f {
        ApiFailure::Network => Failure::Network,
        ApiFailure::Unauthorized => Failure::Unauthorized,
        ApiFailure::NotFound => Failure::NotFound,
        ApiFailure::Rejected => Failure::Rejected,
        ApiFailure::Server => Failure::Server,
        ApiFailure::Protocol => Failure::Protocol,
    }
}

fn to_screen(v: &ViewModel) -> Screen {
    Screen {
        items: v.items.iter().map(to_row).collect(),
        loading: v.loading,
        draft: v.draft.clone(),
        draft_error: v.draft_error.map(|e| match e {
            TitleError::Empty => TitleProblem::Empty,
            TitleError::TooLong => TitleProblem::TooLong,
        }),
        can_submit: v.can_submit,
        banner: v.banner.map(to_failure),
    }
}

fn to_row(i: &ItemView) -> TodoRow {
    TodoRow {
        id: i.id.get(),
        title: i.title.clone(),
        done: i.done,
        changing: i.changing,
    }
}

fn hex_key(k: IdempotencyKey) -> String {
    format!("{:032x}", k.get())
}

fn to_effect(e: &Effect) -> HttpEffect {
    match e {
        Effect::Http { id: request, call } => HttpEffect {
            request_id: request.get(),
            call: match call {
                ApiCall::ListTodos => Call::ListTodos,
                ApiCall::CreateTodo { title, key } => Call::CreateTodo {
                    title: title.as_str().to_owned(),
                    idempotency_key: hex_key(*key),
                },
                ApiCall::CompleteTodo { id, key } => Call::CompleteTodo {
                    id: id.get(),
                    idempotency_key: hex_key(*key),
                },
                ApiCall::ReopenTodo { id, key } => Call::ReopenTodo {
                    id: id.get(),
                    idempotency_key: hex_key(*key),
                },
            },
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const UUID: &str = "123e4567-e89b-12d3-a456-426614174000";

    #[test]
    fn full_round_trip_through_the_bridge() {
        let mut app = Bridge::default();
        let start = app.dispatch(UiEvent::Started).unwrap();
        assert!(start.screen.loading, "start shows a spinner");
        let [
            HttpEffect {
                request_id,
                call: Call::ListTodos,
            },
        ] = start.effects.as_slice()
        else {
            panic!("expected one ListTodos effect, got {:?}", start.effects);
        };

        let loaded = app
            .dispatch(UiEvent::HttpDone {
                request_id: *request_id,
                result: CallResult::Todos {
                    items: vec![ServerTodo {
                        id: 3,
                        title: "Buy milk".into(),
                        done: false,
                    }],
                },
            })
            .unwrap();
        assert_eq!(loaded.screen.items.len(), 1, "list shown");

        app.dispatch(UiEvent::DraftChanged {
            text: "  Call mom ".into(),
        })
        .unwrap();
        let submit = app
            .dispatch(UiEvent::SubmitPressed {
                idempotency_key: UUID.into(),
            })
            .unwrap();
        match submit.effects.as_slice() {
            [
                HttpEffect {
                    call:
                        Call::CreateTodo {
                            title,
                            idempotency_key,
                        },
                    ..
                },
            ] => {
                assert_eq!(title, "Call mom", "title is trimmed by the domain rule");
                assert_eq!(
                    idempotency_key, "123e4567e89b12d3a456426614174000",
                    "same key, normalized"
                );
            }
            other => panic!("expected one CreateTodo effect, got {other:?}"),
        }
        assert!(submit.screen.draft.is_empty(), "input cleared");
    }

    #[test]
    fn invalid_server_data_becomes_a_protocol_failure() {
        let mut app = Bridge::default();
        let start = app.dispatch(UiEvent::Started).unwrap();
        let id = start.effects.first().map(|e| e.request_id).unwrap();
        let update = app
            .dispatch(UiEvent::HttpDone {
                request_id: id,
                result: CallResult::Todos {
                    items: vec![ServerTodo {
                        id: 1,
                        title: "   ".into(),
                        done: false,
                    }],
                },
            })
            .unwrap();
        assert!(
            matches!(update.screen.banner, Some(Failure::Protocol)),
            "got {:?}",
            update.screen.banner
        );
    }

    #[test]
    fn malformed_keys_are_rejected_at_the_bridge() {
        let mut app = Bridge::default();
        assert!(
            matches!(
                app.dispatch(UiEvent::SubmitPressed {
                    idempotency_key: "nope".into()
                }),
                Err(BridgeError::MalformedKey)
            ),
            "malformed key accepted"
        );
    }
}
