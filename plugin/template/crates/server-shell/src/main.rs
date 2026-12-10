//! # server-shell – the thin, unproven shell
//!
//! EVERYTHING that touches the outside world happens here (HTTP, storage, secrets).
//! NOTHING that makes a business decision – only `server-core` does that.
//! Every handler follows the same flow:
//!   HTTP → Untrusted input → parse → Envelope → decide/apply (core) → HTTP
//!
//! Every request that reaches the core is logged as ONE JSON line: the git sha of this binary,
//! the parsed `Envelope` and the outcome. With the same sha, the log replays exactly
//! (see `references/operations.md` of the zdack skill).

use axum::{
    Json, Router,
    extract::{Path, State as Ax},
    http::{HeaderMap, StatusCode, header::AUTHORIZATION},
    response::{IntoResponse, Response},
    routing::{delete, get, post},
};
use domain::{IdempotencyKey, Secret, Title, TitleError, TodoId, Untrusted, UserId};
use serde::Deserialize;
use serde_json::json;
use server_core::{
    Actor, DecideError, Envelope, Event, GuestCmd, Request, Sessions, State, UserCmd, apply_all,
    decide, list_for,
};
use std::sync::{Arc, Mutex, MutexGuard};

/// The commit this binary (and so its core) was built from. CI sets it:
/// `GIT_SHA=$(git rev-parse --short HEAD) cargo build --release`.
const GIT_SHA: &str = match option_env!("GIT_SHA") {
    Some(sha) => sha,
    None => "dev",
};

#[derive(Debug)]
struct App {
    sessions: Sessions,
    store: Mutex<Store>,
}

/// Event log = truth, state = cache derived from it.
#[derive(Debug, Default)]
struct Store {
    events: Vec<Event>,
    state: State,
}

impl Store {
    fn execute(&mut self, envelope: &Envelope) -> Result<Vec<Event>, DecideError> {
        let new = decide(&self.state, envelope)?;
        // Real app: append `new` to the database here (append-only). The only write path.
        self.state = apply_all(std::mem::take(&mut self.state), &new);
        self.events.extend(new.iter().cloned());
        Ok(new)
    }
}

type Shared = Arc<App>;

/// A poisoned mutex (panic in another request) becomes HTTP 500 instead of a panic.
fn lock(app: &App) -> Result<MutexGuard<'_, Store>, Response> {
    app.store
        .lock()
        .map_err(|_poisoned| StatusCode::INTERNAL_SERVER_ERROR.into_response())
}

fn actor(app: &App, headers: &HeaderMap) -> Actor {
    let token = headers
        .get(AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .map(|t| Secret::new(t.to_owned()));
    app.sessions.authenticate(token.as_ref())
}

/// Every mutating request must carry an `Idempotency-Key` header (32 hex digits / UUID).
fn idempotency_key(headers: &HeaderMap) -> Result<IdempotencyKey, Response> {
    let raw = headers
        .get("idempotency-key")
        .and_then(|v| v.to_str().ok())
        .ok_or_else(|| (StatusCode::BAD_REQUEST, "missing Idempotency-Key").into_response())?;
    Untrusted::new(raw.to_owned())
        .parse()
        .map_err(|_malformed| {
            (StatusCode::BAD_REQUEST, "malformed Idempotency-Key").into_response()
        })
}

/// The only place where the HTTP world and the domain meet.
/// A guest CANNOT build a `Request::User`: they lack the `Authenticated` for it.
fn to_request(actor: Actor, cmd: UserCmd) -> Result<Request, Response> {
    match (actor, cmd) {
        (Actor::User(a), cmd) => Ok(Request::User(a, cmd)),
        (Actor::Guest, UserCmd::Log { message }) => Ok(Request::Guest(GuestCmd::Log { message })),
        (
            Actor::Guest,
            UserCmd::Create { .. } | UserCmd::Complete { .. } | UserCmd::Delete { .. },
        ) => Err(StatusCode::UNAUTHORIZED.into_response()),
    }
}

fn run(app: &App, headers: &HeaderMap, cmd: UserCmd) -> Result<Vec<Event>, Response> {
    let key = idempotency_key(headers)?;
    let request = to_request(actor(app, headers), cmd)?;
    let envelope = Envelope { key, request };
    let outcome = {
        let mut store = lock(app)?;
        let outcome = store.execute(&envelope);
        // Logged while the store is locked, so the log order is the order of execution: replay
        // depends on it. `Secret` and `Untrusted` redact themselves in `Debug`.
        tracing::info!(git_sha = GIT_SHA, input = ?envelope, outcome = ?outcome, "request");
        outcome
    };
    outcome.map_err(|e| {
        let code = match e {
            DecideError::NotFound => StatusCode::NOT_FOUND,
            DecideError::IdSpaceExhausted => StatusCode::INSUFFICIENT_STORAGE,
        };
        code.into_response()
    })
}

fn title_error(e: TitleError) -> Response {
    let msg = match e {
        TitleError::Empty => "title must not be empty",
        TitleError::TooLong => "title is too long",
    };
    (StatusCode::UNPROCESSABLE_ENTITY, msg).into_response()
}

// ─────────────── Handlers ───────────────

async fn list(Ax(app): Ax<Shared>, headers: HeaderMap) -> Response {
    let Actor::User(me) = actor(&app, &headers) else {
        return StatusCode::UNAUTHORIZED.into_response();
    };
    let store = match lock(&app) {
        Ok(s) => s,
        Err(r) => return r,
    };
    let items: Vec<_> = list_for(&store.state, &me)
        .into_iter()
        .map(|(id, t)| json!({ "id": id.get(), "title": t.title.as_str(), "done": t.done }))
        .collect();
    Json(items).into_response()
}

#[derive(Debug, Deserialize)]
struct CreateBody {
    title: String,
}

async fn create(Ax(app): Ax<Shared>, headers: HeaderMap, Json(body): Json<CreateBody>) -> Response {
    let title: Title = match Untrusted::new(body.title).parse() {
        Ok(t) => t,
        Err(e) => return title_error(e),
    };
    match run(&app, &headers, UserCmd::Create { title }) {
        Ok(events) => {
            let created = events.iter().find_map(|e| match e {
                Event::Created { id, .. } => Some(id.get()),
                Event::Completed { .. }
                | Event::Deleted { .. }
                | Event::Logged { .. }
                | Event::KeyUsed { .. } => None,
            });
            match created {
                Some(id) => (StatusCode::CREATED, Json(json!({ "id": id }))).into_response(),
                None => (StatusCode::OK, Json(json!({ "duplicate": true }))).into_response(),
            }
        }
        Err(r) => r,
    }
}

async fn complete(Ax(app): Ax<Shared>, headers: HeaderMap, Path(id): Path<u32>) -> Response {
    let id: TodoId = match Untrusted::new(id).parse() {
        Ok(id) => id,
        Err(never) => match never {},
    };
    match run(&app, &headers, UserCmd::Complete { id }) {
        Ok(_) => StatusCode::NO_CONTENT.into_response(),
        Err(r) => r,
    }
}

async fn remove(Ax(app): Ax<Shared>, headers: HeaderMap, Path(id): Path<u32>) -> Response {
    let id: TodoId = match Untrusted::new(id).parse() {
        Ok(id) => id,
        Err(never) => match never {},
    };
    match run(&app, &headers, UserCmd::Delete { id }) {
        Ok(_) => StatusCode::NO_CONTENT.into_response(),
        Err(r) => r,
    }
}

#[derive(Debug, Deserialize)]
struct LogBody {
    message: String,
}

async fn log(Ax(app): Ax<Shared>, headers: HeaderMap, Json(body): Json<LogBody>) -> Response {
    match run(
        &app,
        &headers,
        UserCmd::Log {
            message: body.message,
        },
    ) {
        Ok(_) => StatusCode::ACCEPTED.into_response(),
        Err(r) => r,
    }
}

#[tokio::main]
async fn main() -> std::io::Result<()> {
    tracing_subscriber::fmt().json().flatten_event(true).init();

    // Demo sessions. Real app: issue tokens at login, store only hashes.
    let mut sessions = Sessions::default();
    sessions.insert(Secret::new("alice-token".to_owned()), UserId::from_raw(1));
    sessions.insert(Secret::new("bob-token".to_owned()), UserId::from_raw(2));

    let app: Shared = Arc::new(App {
        sessions,
        store: Mutex::new(Store::default()),
    });

    let router = Router::new()
        .route("/todos", get(list).post(create))
        .route("/todos/{id}/complete", post(complete))
        .route("/todos/{id}", delete(remove))
        .route("/log", post(log))
        .with_state(app);

    let listener = tokio::net::TcpListener::bind("127.0.0.1:3000").await?;
    tracing::info!(git_sha = GIT_SHA, "listening on http://127.0.0.1:3000");
    axum::serve(listener, router).await
}
