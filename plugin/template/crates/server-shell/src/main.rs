//! # server-shell – the thin, unproven shell
//!
//! EVERYTHING that touches the outside world happens here (HTTP, storage, secrets).
//! NOTHING that makes a business decision – only `server-core` does that.
//! Complete mediation: every write AND every read goes through the core.
//!   write: HTTP → Untrusted input → parse → `Envelope`      → decide/apply (core) → HTTP
//!   read:  HTTP → Untrusted input → parse → `QueryEnvelope` → query (core)        → HTTP
//! The shell holds the `State` but cannot read or change it itself (its fields are private).
//!
//! The one unproven step of authority is [`authenticate`]: a credential on the wire becomes
//! an `Actor`. It is the only place that does so, and it is tested below.
//!
//! Every request that reaches the core is logged as ONE JSON line: the git sha of this binary,
//! the parsed `Envelope` and the outcome. With the same sha, the log replays exactly
//! (see `references/operations.md` of the zdack skill).

use axum::{
    Json, Router,
    extract::{Path, State as Ax},
    http::{HeaderMap, StatusCode, header::AUTHORIZATION},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use domain::{IdempotencyKey, Secret, Title, TitleError, TodoId, Untrusted, UserId};
use serde::Deserialize;
use serde_json::json;
use server_core::{
    Actor, DecideError, Envelope, Event, GuestCmd, Query, QueryEnvelope, QueryError, Request,
    Sessions, State, TodoView, UserCmd, View, apply_all, decide, query,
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

/// THE AUTHENTICATION POINT – the only place where a credential becomes an [`Actor`], for
/// reads and writes alike. Unproven (it parses HTTP); kept this small so the tests below can
/// cover it. `Authorization: Bearer <token>` (scheme case-insensitive, RFC 9110) with a
/// registered token gives that user; anything else, including a malformed header, a guest.
/// Proven around it: only `Sessions::authenticate` makes an `Authenticated` (trybuild case
/// `forge_authenticated`). Not proven: how tokens get into `Sessions` (login, issuing).
fn authenticate(sessions: &Sessions, headers: &HeaderMap) -> Actor {
    let token = headers
        .get(AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.split_once(' '))
        .filter(|(scheme, _)| scheme.eq_ignore_ascii_case("bearer"))
        .map(|(_, token)| Secret::new(token.to_owned()));
    sessions.authenticate(token.as_ref())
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
    let request = to_request(authenticate(&app.sessions, headers), cmd)?;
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

/// Every read: authenticate, build the `QueryEnvelope`, ask the core. Guests read nothing.
fn ask(app: &App, headers: &HeaderMap, q: Query) -> Result<View, Response> {
    let Actor::User(reader) = authenticate(&app.sessions, headers) else {
        return Err(StatusCode::UNAUTHORIZED.into_response());
    };
    let envelope = QueryEnvelope { reader, query: q };
    let answer = {
        let store = lock(app)?;
        query(&store.state, &envelope)
    };
    // One line per read, like writes; the view's content (personal data) is not logged.
    let outcome = answer.as_ref().map(|_view| "view");
    tracing::info!(git_sha = GIT_SHA, input = ?envelope, outcome = ?outcome, "query");
    answer.map_err(|e| match e {
        QueryError::NotFound => StatusCode::NOT_FOUND.into_response(),
    })
}

fn todo_json(v: &TodoView) -> serde_json::Value {
    json!({ "id": v.id.get(), "title": v.title.as_str(), "done": v.done })
}

/// The core answered a different question than asked: impossible by P10, still handled.
fn wrong_view() -> Response {
    StatusCode::INTERNAL_SERVER_ERROR.into_response()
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
    match ask(&app, &headers, Query::MyTodos) {
        Ok(View::Todos(items)) => {
            Json(items.iter().map(todo_json).collect::<Vec<_>>()).into_response()
        }
        Ok(View::Todo(_)) => wrong_view(),
        Err(r) => r,
    }
}

async fn show(Ax(app): Ax<Shared>, headers: HeaderMap, Path(id): Path<u32>) -> Response {
    let id: TodoId = match Untrusted::new(id).parse() {
        Ok(id) => id,
        Err(never) => match never {},
    };
    match ask(&app, &headers, Query::Todo { id }) {
        Ok(View::Todo(item)) => Json(todo_json(&item)).into_response(),
        Ok(View::Todos(_)) => wrong_view(),
        Err(r) => r,
    }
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
        .route("/todos/{id}", get(show).delete(remove))
        .route("/log", post(log))
        .with_state(app);

    let listener = tokio::net::TcpListener::bind("127.0.0.1:3000").await?;
    tracing::info!(git_sha = GIT_SHA, "listening on http://127.0.0.1:3000");
    axum::serve(listener, router).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::HeaderValue;

    fn sessions() -> Sessions {
        let mut sessions = Sessions::default();
        sessions.insert(Secret::new("alice-token".to_owned()), UserId::from_raw(1));
        sessions
    }

    fn with_authorization(value: &[u8]) -> HeaderMap {
        let mut headers = HeaderMap::new();
        headers.insert(AUTHORIZATION, HeaderValue::from_bytes(value).unwrap());
        headers
    }

    fn user(actor: &Actor) -> Option<UserId> {
        match actor {
            Actor::User(a) => Some(a.user()),
            Actor::Guest => None,
        }
    }

    #[test]
    fn a_registered_bearer_token_authenticates_its_user() {
        let s = sessions();
        for header in [
            &b"Bearer alice-token"[..],
            b"bearer alice-token",
            b"BEARER alice-token",
        ] {
            assert_eq!(
                user(&authenticate(&s, &with_authorization(header))),
                Some(UserId::from_raw(1)),
                "{header:?}"
            );
        }
    }

    #[test]
    fn everything_else_is_a_guest() {
        let s = sessions();
        assert_eq!(
            user(&authenticate(&s, &HeaderMap::new())),
            None,
            "no header"
        );
        for header in [
            &b"Bearer bob-token"[..],  // unknown token
            b"Bearer ",                // empty token
            b"Bearer  alice-token",    // token with a leading space is another token
            b"alice-token",            // no scheme
            b"Basic alice-token",      // another scheme
            b"Bearer alice-token\xff", // not visible ASCII
        ] {
            assert_eq!(
                user(&authenticate(&s, &with_authorization(header))),
                None,
                "{header:?}"
            );
        }
    }
}
