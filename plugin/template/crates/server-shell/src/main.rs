//! # server-shell – the thin, unproven shell
//!
//! EVERYTHING that touches the outside world happens here (HTTP, storage, secrets, logs).
//! NOTHING that makes a business decision – only `server-core` does that.
//! Complete mediation: every write AND every read goes through the core.
//!   write: HTTP → Untrusted input → parse → `Envelope`      → `Ledger::transact` (core) → HTTP
//!   read:  HTTP → Untrusted input → parse → `QueryEnvelope` → `Ledger::query` (core)    → HTTP
//! The shell holds the core's `Ledger` in a `Mutex<Store>`, but cannot read or change it itself,
//! and cannot commit a decision made on another snapshot (see `server-core/src/ledger.rs`).
//!
//! The one unproven step of authority is [`authenticate`]: a credential on the wire becomes
//! an `Actor`. It is the only place that does so, and it is tested below.
//!
//! - `wire.rs`: the border's parsers, one set for HTTP, the journal and the request log.
//! - `journal.rs`: with `--journal <file>`, every accepted request is appended as one JSON line
//!   and synced before the ledger changes; at startup `Ledger::restore` decides every entry again.
//! - `log.rs`, `store.rs`: one JSON line per request on stdout, written under the store's lock,
//!   so the log order is the commit order. A line that reached the core is a replayable input.
//! - `replay.rs`: `server-shell replay <log>` reruns a log through the core and stops at the
//!   first line the core decides differently (`references/operations.md` of the zdack skill).

mod journal;
mod log;
mod replay;
mod store;
#[cfg(test)]
mod testing;
mod wire;

use axum::{
    Json, Router,
    extract::{
        Path, State as Ax,
        rejection::{JsonRejection, PathRejection},
    },
    http::{HeaderMap, StatusCode, header::AUTHORIZATION},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use domain::{IdempotencyKey, Secret, UserId};
use log::Sink;
use replay::Report;
use serde::Deserialize;
use serde_json::json;
use server_core::{
    Actor, DecideError, Envelope, Event, EventKind, Ledger, QueryEnvelope, QueryError, Request,
    Sessions, TodoView, UserCmd, View,
};
use std::ffi::OsString;
use std::fs::File;
use std::io::{self, BufReader, Write};
use std::path::{Path as FsPath, PathBuf};
use std::process::ExitCode;
use std::sync::{Arc, Mutex, MutexGuard};
use store::Store;
use wire::{RawCmd, RawQuery, Reject, command, guest_cmd, parse_key};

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

/// Who an actor is, as the log writes it.
fn user_of(actor: &Actor) -> Option<UserId> {
    match actor {
        Actor::User(a) => Some(a.user()),
        Actor::Guest => None,
    }
}

/// Every mutating request must carry an `Idempotency-Key` header (32 hex digits / UUID).
fn idempotency_key(headers: &HeaderMap) -> Result<IdempotencyKey, Reject> {
    let raw = headers
        .get("idempotency-key")
        .and_then(|v| v.to_str().ok())
        .ok_or(Reject::MissingKey)?;
    parse_key(raw.to_owned())
}

/// The only place where the HTTP world and the domain meet.
/// A guest CANNOT build a `Request::User`: they lack the `Authenticated` for it.
fn to_request(actor: Actor, cmd: UserCmd) -> Result<Request, Reject> {
    match actor {
        Actor::User(a) => Ok(Request::User(a, cmd)),
        Actor::Guest => Ok(Request::Guest(guest_cmd(cmd)?)),
    }
}

/// The border for writes: key, command and actor parsed into the envelope the core receives.
fn envelope(headers: &HeaderMap, actor: Actor, raw: RawCmd) -> Result<Envelope, Reject> {
    let key = idempotency_key(headers)?;
    let request = to_request(actor, command(raw)?)?;
    Ok(Envelope { key, request })
}

/// Every write: parse at the border (a refusal is logged with its reason), then one transaction
/// through the store, which logs the line while it holds the lock.
fn run(app: &App, headers: &HeaderMap, route: &str, raw: RawCmd) -> Result<Vec<Event>, Response> {
    let actor = authenticate(&app.sessions, headers);
    let user = user_of(&actor);
    let envelope = match envelope(headers, actor, raw) {
        Ok(envelope) => envelope,
        Err(reason) => {
            lock(app)?.refused(route, user, reason);
            return Err(reason.response());
        }
    };
    let committed = lock(app)?.execute(&envelope);
    match committed {
        Ok(Ok(events)) => Ok(events),
        Ok(Err(e)) => Err(refusal(e)),
        // Not persisted, so not applied: the client may retry with the same key.
        Err(_not_persisted) => Err(StatusCode::SERVICE_UNAVAILABLE.into_response()),
    }
}

/// The response to a request the core refused.
///
/// A key reused for a different request is 422, as the IETF HTTPAPI draft on the
/// `Idempotency-Key` header specifies for "an idempotency key reused with a different request
/// payload": the request is well-formed, but cannot be processed with this key.
fn refusal(e: DecideError) -> Response {
    match e {
        DecideError::NotFound => StatusCode::NOT_FOUND.into_response(),
        DecideError::IdSpaceExhausted => StatusCode::INSUFFICIENT_STORAGE.into_response(),
        DecideError::KeyReused => (
            StatusCode::UNPROCESSABLE_ENTITY,
            "Idempotency-Key already used for a different request",
        )
            .into_response(),
    }
}

/// Every read: authenticate, build the `QueryEnvelope`, ask the core. Guests read nothing.
fn ask(app: &App, headers: &HeaderMap, route: &str, raw: RawQuery) -> Result<View, Response> {
    let Actor::User(reader) = authenticate(&app.sessions, headers) else {
        lock(app)?.refused(route, None, Reject::LoginRequired);
        return Err(Reject::LoginRequired.response());
    };
    let envelope = QueryEnvelope {
        reader,
        query: wire::query(raw),
    };
    lock(app)?.ask(&envelope).map_err(|e| match e {
        QueryError::NotFound => StatusCode::NOT_FOUND.into_response(),
    })
}

/// What an axum extractor parsed, or its refusal, logged like every border refusal.
fn extracted<T>(
    app: &App,
    headers: &HeaderMap,
    route: &str,
    parsed: Result<T, impl IntoResponse>,
) -> Result<T, Response> {
    parsed.map_err(|rejection| {
        let user = user_of(&authenticate(&app.sessions, headers));
        if let Ok(mut store) = app.store.lock() {
            store.refused(route, user, Reject::BadRequest);
        }
        rejection.into_response()
    })
}

fn todo_json(v: &TodoView) -> serde_json::Value {
    json!({ "id": v.id.get(), "title": v.title.as_str(), "done": v.done })
}

/// The core answered a different question than asked: impossible by P10, still handled.
fn wrong_view() -> Response {
    StatusCode::INTERNAL_SERVER_ERROR.into_response()
}

// ─────────────── Handlers ───────────────

async fn list(Ax(app): Ax<Shared>, headers: HeaderMap) -> Response {
    match ask(&app, &headers, "GET /todos", RawQuery::MyTodos) {
        Ok(View::Todos(items)) => {
            Json(items.iter().map(todo_json).collect::<Vec<_>>()).into_response()
        }
        Ok(View::Todo(_)) => wrong_view(),
        Err(r) => r,
    }
}

async fn show(
    Ax(app): Ax<Shared>,
    headers: HeaderMap,
    id: Result<Path<u32>, PathRejection>,
) -> Response {
    const ROUTE: &str = "GET /todos/{id}";
    let id = match extracted(&app, &headers, ROUTE, id) {
        Ok(Path(id)) => id,
        Err(r) => return r,
    };
    match ask(&app, &headers, ROUTE, RawQuery::Todo { id }) {
        Ok(View::Todo(item)) => Json(todo_json(&item)).into_response(),
        Ok(View::Todos(_)) => wrong_view(),
        Err(r) => r,
    }
}

#[derive(Debug, Deserialize)]
struct CreateBody {
    title: String,
}

async fn create(
    Ax(app): Ax<Shared>,
    headers: HeaderMap,
    body: Result<Json<CreateBody>, JsonRejection>,
) -> Response {
    const ROUTE: &str = "POST /todos";
    let title = match extracted(&app, &headers, ROUTE, body) {
        Ok(Json(body)) => body.title,
        Err(r) => return r,
    };
    match run(&app, &headers, ROUTE, RawCmd::Create { title }) {
        Ok(events) => {
            let created = events.iter().find_map(|e| match e.kind() {
                EventKind::Created { id, .. } => Some(id.get()),
                EventKind::Completed { .. }
                | EventKind::Reopened { .. }
                | EventKind::Deleted { .. }
                | EventKind::Logged { .. }
                | EventKind::KeyUsed { .. } => None,
            });
            match created {
                Some(id) => (StatusCode::CREATED, Json(json!({ "id": id }))).into_response(),
                None => (StatusCode::OK, Json(json!({ "duplicate": true }))).into_response(),
            }
        }
        Err(r) => r,
    }
}

async fn complete(
    Ax(app): Ax<Shared>,
    headers: HeaderMap,
    id: Result<Path<u32>, PathRejection>,
) -> Response {
    const ROUTE: &str = "POST /todos/{id}/complete";
    let id = match extracted(&app, &headers, ROUTE, id) {
        Ok(Path(id)) => id,
        Err(r) => return r,
    };
    match run(&app, &headers, ROUTE, RawCmd::Complete { id }) {
        Ok(_) => StatusCode::NO_CONTENT.into_response(),
        Err(r) => r,
    }
}

async fn reopen(
    Ax(app): Ax<Shared>,
    headers: HeaderMap,
    id: Result<Path<u32>, PathRejection>,
) -> Response {
    const ROUTE: &str = "POST /todos/{id}/reopen";
    let id = match extracted(&app, &headers, ROUTE, id) {
        Ok(Path(id)) => id,
        Err(r) => return r,
    };
    match run(&app, &headers, ROUTE, RawCmd::Reopen { id }) {
        Ok(_) => StatusCode::NO_CONTENT.into_response(),
        Err(r) => r,
    }
}

async fn remove(
    Ax(app): Ax<Shared>,
    headers: HeaderMap,
    id: Result<Path<u32>, PathRejection>,
) -> Response {
    const ROUTE: &str = "DELETE /todos/{id}";
    let id = match extracted(&app, &headers, ROUTE, id) {
        Ok(Path(id)) => id,
        Err(r) => return r,
    };
    match run(&app, &headers, ROUTE, RawCmd::Delete { id }) {
        Ok(_) => StatusCode::NO_CONTENT.into_response(),
        Err(r) => r,
    }
}

#[derive(Debug, Deserialize)]
struct LogBody {
    message: String,
}

async fn log(
    Ax(app): Ax<Shared>,
    headers: HeaderMap,
    body: Result<Json<LogBody>, JsonRejection>,
) -> Response {
    const ROUTE: &str = "POST /log";
    let message = match extracted(&app, &headers, ROUTE, body) {
        Ok(Json(body)) => body.message,
        Err(r) => return r,
    };
    match run(&app, &headers, ROUTE, RawCmd::Log { message }) {
        Ok(_) => StatusCode::ACCEPTED.into_response(),
        Err(r) => r,
    }
}

// ─────────────── Command line ───────────────

const USAGE: &str = "usage: server-shell [--journal <file>]
       server-shell replay <log> [--from <journal>] [--emit-test <line>]";

/// What the command line asks for.
#[derive(Debug, PartialEq, Eq)]
enum Cli {
    /// Serve HTTP, optionally persisted to a journal.
    Serve { journal: Option<PathBuf> },
    /// Replay a request log (`replay.rs`).
    Replay {
        log: PathBuf,
        from: Option<PathBuf>,
        emit_test: Option<usize>,
    },
}

fn cli(args: Vec<OsString>) -> Option<Cli> {
    let mut args = args.into_iter();
    match args.next() {
        None => Some(Cli::Serve { journal: None }),
        Some(flag) if flag == "--journal" => match (args.next(), args.next()) {
            (Some(path), None) => Some(Cli::Serve {
                journal: Some(path.into()),
            }),
            (None | Some(_), _) => None,
        },
        Some(sub) if sub == "replay" => {
            let log = args.next()?.into();
            let (mut from, mut emit_test) = (None, None);
            while let Some(flag) = args.next() {
                let value = args.next()?;
                if flag == "--from" && from.is_none() {
                    from = Some(value.into());
                } else if flag == "--emit-test" && emit_test.is_none() {
                    emit_test = Some(value.to_str()?.parse().ok()?);
                } else {
                    return None;
                }
            }
            Some(Cli::Replay {
                log,
                from,
                emit_test,
            })
        }
        Some(_) => None,
    }
}

/// Writes `text` as one line and ends with `code` (or a failure, if the line cannot be written).
fn report(code: ExitCode, mut out: impl Write, text: &str) -> ExitCode {
    if writeln!(out, "{text}").is_ok() {
        code
    } else {
        ExitCode::FAILURE
    }
}

fn run_replay(log: &FsPath, from: Option<&FsPath>, emit_test: Option<usize>) -> ExitCode {
    let restored = match from {
        Some(journal) => replay::from_journal(journal),
        None => Ok(replay::empty()),
    };
    let opened = restored.and_then(|start| Ok((start, File::open(log)?)));
    let (start, file) = match opened {
        Ok(opened) => opened,
        Err(e) => return report(ExitCode::FAILURE, io::stderr(), &format!("replay: {e}")),
    };
    match replay::replay(BufReader::new(file), start, GIT_SHA, emit_test) {
        Ok(Report::Replayed(counts)) => report(
            ExitCode::SUCCESS,
            io::stdout(),
            &format!(
                "replayed with build {GIT_SHA}: every line as logged ({} requests decided, {} reads answered, {} refused at the border with nothing to replay)",
                counts.commands, counts.queries, counts.refused
            ),
        ),
        Ok(Report::Test(test)) => report(ExitCode::SUCCESS, io::stdout(), &test),
        Err(e) => report(ExitCode::FAILURE, io::stderr(), &format!("replay: {e}")),
    }
}

async fn serve(journal: Option<&FsPath>) -> io::Result<()> {
    // Demo sessions. Real app: issue tokens at login, store only hashes.
    let mut sessions = Sessions::default();
    sessions.insert(Secret::new("alice-token".to_owned()), UserId::from_raw(1));
    sessions.insert(Secret::new("bob-token".to_owned()), UserId::from_raw(2));

    let (ledger, journal) = match journal {
        Some(path) => journal::open_journal(path)?,
        None => (Ledger::default(), journal::Journal::default()),
    };
    let app: Shared = Arc::new(App {
        sessions,
        store: Mutex::new(Store::new(ledger, journal, Sink::Stdout)),
    });

    let router = Router::new()
        .route("/todos", get(list).post(create))
        .route("/todos/{id}/complete", post(complete))
        .route("/todos/{id}/reopen", post(reopen))
        .route("/todos/{id}", get(show).delete(remove))
        .route("/log", post(log))
        .with_state(app);

    let listener = tokio::net::TcpListener::bind("127.0.0.1:3000").await?;
    tracing::info!(git_sha = GIT_SHA, "listening on http://127.0.0.1:3000");
    axum::serve(listener, router).await
}

#[tokio::main]
async fn main() -> ExitCode {
    // Diagnostics go to stderr; stdout is the request log, one JSON line per request.
    tracing_subscriber::fmt()
        .json()
        .flatten_event(true)
        .with_writer(io::stderr)
        .init();
    match cli(std::env::args_os().skip(1).collect()) {
        Some(Cli::Serve { journal }) => match serve(journal.as_deref()).await {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => report(
                ExitCode::FAILURE,
                io::stderr(),
                &format!("server-shell: {e}"),
            ),
        },
        Some(Cli::Replay {
            log,
            from,
            emit_test,
        }) => run_replay(&log, from.as_deref(), emit_test),
        None => report(ExitCode::from(2), io::stderr(), USAGE),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{ALICE, BOB, app_with, journal_file, log_of, request, with_authorization};
    use std::collections::BTreeSet;
    use std::fs::OpenOptions;
    use std::thread;

    fn sessions() -> Sessions {
        let mut sessions = Sessions::default();
        sessions.insert(Secret::new("alice-token".to_owned()), UserId::from_raw(1));
        sessions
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
                user_of(&authenticate(&s, &with_authorization(header))),
                Some(UserId::from_raw(1)),
                "{header:?}"
            );
        }
    }

    #[test]
    fn everything_else_is_a_guest() {
        let s = sessions();
        assert_eq!(
            user_of(&authenticate(&s, &HeaderMap::new())),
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
                user_of(&authenticate(&s, &with_authorization(header))),
                None,
                "{header:?}"
            );
        }
    }

    #[test]
    fn the_command_line_names_serve_or_replay() {
        let args = |a: &[&str]| a.iter().map(OsString::from).collect::<Vec<_>>();
        assert_eq!(cli(args(&[])), Some(Cli::Serve { journal: None }), "serve");
        assert_eq!(
            cli(args(&["--journal", "j"])),
            Some(Cli::Serve {
                journal: Some("j".into())
            }),
            "serve with a journal"
        );
        assert_eq!(
            cli(args(&["replay", "l", "--emit-test", "3", "--from", "j"])),
            Some(Cli::Replay {
                log: "l".into(),
                from: Some("j".into()),
                emit_test: Some(3)
            }),
            "replay"
        );
        for wrong in [
            &["--journal"][..],
            &["replay"],
            &["replay", "l", "--emit-test", "x"],
            &["replay", "l", "--from"],
            &["replay", "l", "--from", "a", "--from", "b"],
            &["serve"],
        ] {
            assert_eq!(cli(args(wrong)), None, "{wrong:?}");
        }
    }

    // ─────────────── The store under concurrency, its journal and its log ───────────────

    fn create_cmd(title: &str) -> RawCmd {
        RawCmd::Create {
            title: title.to_owned(),
        }
    }

    fn created_id(events: &[Event]) -> Option<u32> {
        events.iter().find_map(|e| match e.kind() {
            EventKind::Created { id, .. } => Some(id.get()),
            EventKind::Completed { .. }
            | EventKind::Reopened { .. }
            | EventKind::Deleted { .. }
            | EventKind::Logged { .. }
            | EventKind::KeyUsed { .. } => None,
        })
    }

    /// The reader's todos as `(id, title, done)`, through the core's query.
    fn todos_of(app: &App, token: &str) -> Vec<(u32, String, bool)> {
        match ask(
            app,
            &with_authorization(format!("Bearer {token}").as_bytes()),
            "GET /todos",
            RawQuery::MyTodos,
        ) {
            Ok(View::Todos(items)) => items
                .iter()
                .map(|v| (v.id.get(), v.title.as_str().to_owned(), v.done))
                .collect(),
            Ok(View::Todo(_)) | Err(_) => panic!("the list query answers with a list"),
        }
    }

    fn read_journal(path: &FsPath) -> Vec<server_core::Entry> {
        std::fs::read_to_string(path)
            .unwrap()
            .lines()
            .map(|line| {
                serde_json::from_str::<journal::StoredEntry>(line)
                    .unwrap()
                    .parse()
                    .unwrap()
            })
            .collect()
    }

    /// What one thread's requests got back: the events, or the HTTP status.
    #[derive(Debug)]
    struct Raced {
        deletes: bool,
        shared: Result<Vec<Event>, StatusCode>,
        own: Result<Vec<Event>, StatusCode>,
        conflicting: Result<Vec<Event>, StatusCode>,
        foreign: Result<Vec<Event>, StatusCode>,
    }

    fn status(r: Result<Vec<Event>, Response>) -> Result<Vec<Event>, StatusCode> {
        r.map_err(|response| response.status())
    }

    /// `threads` threads at once: each sends the same create (one key), its own create, a
    /// complete (even threads) or a delete (odd threads) of `target`, and bob's delete of it.
    fn race(app: &App, threads: u128, target: u32) -> Vec<Raced> {
        thread::scope(|scope| {
            let handles: Vec<_> = (0..threads)
                .map(|t| {
                    scope.spawn(move || {
                        let deletes = t % 2 == 1;
                        let cmd = if deletes {
                            RawCmd::Delete { id: target }
                        } else {
                            RawCmd::Complete { id: target }
                        };
                        let bob_deletes = RawCmd::Delete { id: target };
                        let send =
                            |token, key, raw| status(run(app, &request(token, key), "", raw));
                        Raced {
                            deletes,
                            shared: send(ALICE, 100, create_cmd("shared")),
                            own: send(ALICE, t.saturating_add(200), create_cmd("own")),
                            conflicting: send(ALICE, t.saturating_add(300), cmd),
                            foreign: send(BOB, t.saturating_add(400), bob_deletes),
                        }
                    })
                })
                .collect();
            handles.into_iter().map(|h| h.join().unwrap()).collect()
        })
    }

    /// The journal holds every key at most once, and nothing touches `target` after its delete.
    fn check_journal(journal: &[server_core::Entry], target: u32) {
        let keys: BTreeSet<_> = journal.iter().map(|e| e.key).collect();
        assert_eq!(keys.len(), journal.len(), "every key is journaled once");
        let is_target = |id: &domain::TodoId| id.get() == target;
        let touches = |k: &EventKind| match k {
            EventKind::Completed { id, .. }
            | EventKind::Reopened { id, .. }
            | EventKind::Deleted { id, .. } => is_target(id),
            EventKind::Created { .. } | EventKind::Logged { .. } | EventKind::KeyUsed { .. } => {
                false
            }
        };
        let mut after_delete = journal
            .iter()
            .flat_map(|e| &e.events)
            .skip_while(|k| !matches!(k, EventKind::Deleted { id, .. } if is_target(id)))
            .skip(1);
        assert!(!after_delete.any(touches), "nothing happens after a delete");
    }

    /// N threads at once against the real store, with duplicate and conflicting requests.
    /// Afterwards: one create for the shared key, unique IDs, exactly one winning delete, nothing
    /// done to the todo after it, bob refused every time, the journal restores to a ledger that
    /// answers the same, and the request log replays: its order is the commit order. ("tested":
    /// one schedule per run; every interleaving of two requests is model-checked in
    /// `server-core`, F6 and F7.)
    #[test]
    fn concurrent_conflicting_and_duplicate_requests_keep_the_spec() {
        let path = journal_file("concurrent");
        let app = app_with(journal::open_journal(&path).unwrap());
        let first = run(&app, &request(ALICE, 1), "", create_cmd("first")).unwrap();
        let target = created_id(&first).unwrap();
        let raced = race(&app, 8, target);

        let shared: Vec<u32> = raced
            .iter()
            .filter_map(|r| created_id(r.shared.as_ref().unwrap()))
            .collect();
        assert_eq!(shared.len(), 1, "one key, one todo: {raced:?}");
        let mut ids = BTreeSet::from([target]);
        ids.extend(shared);
        for r in &raced {
            let own = created_id(r.own.as_ref().unwrap()).unwrap();
            assert!(ids.insert(own), "IDs are unique");
            assert!(
                matches!(r.conflicting, Ok(_) | Err(StatusCode::NOT_FOUND)),
                "{r:?}"
            );
            assert_eq!(
                r.foreign.as_ref().err(),
                Some(&StatusCode::NOT_FOUND),
                "bob is refused"
            );
        }
        let deletes_won = raced
            .iter()
            .filter(|r| r.deletes && r.conflicting.is_ok())
            .count();
        assert_eq!(deletes_won, 1, "one delete wins, the others find nothing");
        check_journal(&read_journal(&path), target);

        let listed = todos_of(&app, ALICE);
        let ids_left: Vec<u32> = ids.into_iter().filter(|id| *id != target).collect();
        let listed_ids: Vec<u32> = listed.iter().map(|(id, _, _)| *id).collect();
        assert_eq!(
            listed_ids, ids_left,
            "every created todo but the deleted one"
        );

        let restored = app_with(journal::open_journal(&path).unwrap());
        assert_eq!(
            todos_of(&restored, ALICE),
            listed,
            "the journal restores alice's"
        );
        assert_eq!(todos_of(&restored, BOB), todos_of(&app, BOB), "and bob's");

        let log = log_of(&app);
        assert_eq!(
            replay::replay(log.as_bytes(), replay::empty(), GIT_SHA, None).map(|_| ()),
            Ok(()),
            "the log of racing requests replays"
        );
        let _ignored = std::fs::remove_file(&path);
    }

    /// A journal entry the core does not decide the same way stops the start: here a line that
    /// claims bob deleted alice's todo.
    #[test]
    fn a_forged_journal_line_does_not_restore() {
        let path = journal_file("forged");
        let app = app_with(journal::open_journal(&path).unwrap());
        let first = run(&app, &request(ALICE, 1), "", create_cmd("mine")).unwrap();
        let id = created_id(&first).unwrap();
        drop(app);

        let forged = format!(
            r#"{{"key":"{:032x}","claim":{{"by":"user","user":2,"command":{{"cmd":"delete","id":{id}}}}},"events":[{{"event":"deleted","id":{id},"by":2}},{{"event":"key_used","key":"{:032x}","claim":{{"by":"user","user":2,"command":{{"cmd":"delete","id":{id}}}}}}}]}}"#,
            2_u128, 2_u128
        );
        let mut file = OpenOptions::new().append(true).open(&path).unwrap();
        writeln!(file, "{forged}").unwrap();
        drop(file);

        let refused = journal::open_journal(&path).map(|_| ()).unwrap_err();
        assert_eq!(refused.to_string(), "journal line 2: Rejected(NotFound)");
        let _ignored = std::fs::remove_file(&path);
    }

    /// The same key with the same request is a retry; with a different request it is refused
    /// with 422 and changes nothing; another user's use of the key is another key. Reopen undoes
    /// a complete, and the journal of all of it restores.
    #[test]
    fn a_reused_key_is_refused_and_a_done_todo_reopens() {
        let path = journal_file("reuse-reopen");
        let app = app_with(journal::open_journal(&path).unwrap());
        let send = |token, key, raw| status(run(&app, &request(token, key), "", raw));
        let first = send(ALICE, 1, create_cmd("milk")).unwrap();
        let id = created_id(&first).unwrap();
        assert_eq!(
            send(ALICE, 1, create_cmd("milk")),
            Ok(vec![]),
            "a retry: accepted, nothing happens"
        );
        assert_eq!(
            send(ALICE, 1, create_cmd("bread")),
            Err(StatusCode::UNPROCESSABLE_ENTITY),
            "the same key for another title"
        );
        assert_eq!(
            send(ALICE, 1, RawCmd::Complete { id }),
            Err(StatusCode::UNPROCESSABLE_ENTITY),
            "the same key for another command"
        );
        assert!(
            created_id(&send(BOB, 1, create_cmd("bread")).unwrap()).is_some(),
            "bob's key 1 is another key"
        );
        assert!(send(ALICE, 2, RawCmd::Complete { id }).is_ok(), "completed");
        assert_eq!(todos_of(&app, ALICE), vec![(id, "milk".to_owned(), true)]);
        assert!(send(ALICE, 3, RawCmd::Reopen { id }).is_ok(), "reopened");
        assert_eq!(todos_of(&app, ALICE), vec![(id, "milk".to_owned(), false)]);
        assert_eq!(
            send(BOB, 2, RawCmd::Reopen { id }),
            Err(StatusCode::NOT_FOUND),
            "a foreign todo, as if missing"
        );
        let restored = app_with(journal::open_journal(&path).unwrap());
        assert_eq!(
            todos_of(&restored, ALICE),
            todos_of(&app, ALICE),
            "restores"
        );
        let log = log_of(&app);
        assert_eq!(
            replay::replay(log.as_bytes(), replay::empty(), GIT_SHA, None).map(|_| ()),
            Ok(()),
            "and the log replays, refusals included"
        );
        let _ignored = std::fs::remove_file(&path);
    }
}
