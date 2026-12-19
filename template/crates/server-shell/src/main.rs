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
//! - `journal.rs`: with `--journal <file>`, every request carried out is appended as one JSON
//!   line and synced before the ledger changes; at startup `Ledger::restore` decides every entry
//!   again.
//! - `log.rs`, `store.rs`: one JSON line per request on stdout, written under the store's lock,
//!   so the log order is the commit order. A line that reached the core is a replayable input.
//!   Write-ahead: a request counts only once its record (journal entry, log line) is written;
//!   then it is applied and answered. A record that cannot be written changes nothing and is
//!   answered 503, and every response waits for its line.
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
    Accepted, Actor, DecideError, Envelope, EventKind, Ledger, QueryEnvelope, QueryError, Request,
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

/// The response to a request whose record (its log line, its journal entry) could not be
/// written: nothing happened, and the client may send it again, with the same key for a write.
fn unavailable() -> Response {
    (
        StatusCode::SERVICE_UNAVAILABLE,
        "not recorded, so nothing happened: send it again (a write with the same Idempotency-Key)",
    )
        .into_response()
}

/// A refusal at the border, answered once its line is written.
fn refuse(app: &App, route: &str, user: Option<UserId>, reason: Reject) -> Response {
    match lock(app).map(|mut store| store.refused(route, user, reason)) {
        Ok(Ok(())) => reason.response(),
        Ok(Err(_unlogged)) => unavailable(),
        Err(poisoned) => poisoned,
    }
}

/// Every write: parse at the border (a refusal is logged with its reason), then one transaction
/// through the store, which records the request (journal entry, log line) while it holds the
/// lock, and only then applies it. The answer is what that commit returned.
fn run(app: &App, headers: &HeaderMap, route: &str, raw: RawCmd) -> Result<Accepted, Response> {
    let actor = authenticate(&app.sessions, headers);
    let user = user_of(&actor);
    let envelope = match envelope(headers, actor, raw) {
        Ok(envelope) => envelope,
        Err(reason) => return Err(refuse(app, route, user, reason)),
    };
    let committed = lock(app)?.execute(&envelope);
    match committed {
        Ok(Ok(accepted)) => Ok(accepted),
        Ok(Err(e)) => Err(refusal(e)),
        // Not recorded, so not applied: the client retries with the same key, decided afresh.
        Err(_unrecorded) => Err(unavailable()),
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
        return Err(refuse(app, route, None, Reject::LoginRequired));
    };
    let envelope = QueryEnvelope {
        reader,
        query: wire::query(raw),
    };
    match lock(app)?.ask(&envelope) {
        Ok(Ok(view)) => Ok(view),
        Ok(Err(QueryError::NotFound)) => Err(StatusCode::NOT_FOUND.into_response()),
        // Its line could not be written: one line per request, so no answer without one.
        Err(_unlogged) => Err(unavailable()),
    }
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
        match lock(app).map(|mut store| store.refused(route, user, Reject::BadRequest)) {
            Ok(Ok(())) => rejection.into_response(),
            Ok(Err(_unlogged)) => unavailable(),
            Err(poisoned) => poisoned,
        }
    })
}

fn todo_json(v: &TodoView) -> serde_json::Value {
    json!({ "id": v.id.get(), "title": v.title.as_str(), "done": v.done })
}

/// The core answered a different question than asked: impossible by P10, still handled.
fn wrong_view() -> Response {
    StatusCode::INTERNAL_SERVER_ERROR.into_response()
}

/// The ID of the todo a create was told of: the new one, or, for a retry, the one the first
/// request created (F9).
fn created_id(told: &[EventKind]) -> Option<u32> {
    told.iter().find_map(|e| match e {
        EventKind::Created { id, .. } => Some(id.get()),
        EventKind::Completed { .. }
        | EventKind::Reopened { .. }
        | EventKind::Deleted { .. }
        | EventKind::Logged { .. }
        | EventKind::KeyUsed { .. } => None,
    })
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
        // The first request and every retry of it get the same answer: the same ID, 201.
        Ok(accepted) => match created_id(&accepted.told()) {
            Some(id) => (StatusCode::CREATED, Json(json!({ "id": id }))).into_response(),
            // An accepted create always creates (F1) or repeats its creation (F9).
            None => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
        },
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

    /// The ID a create's outcome tells, first time or retry.
    fn id_of(accepted: &Accepted) -> Option<u32> {
        created_id(&accepted.told())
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

    /// What one thread's requests got back: the outcome, or the HTTP status.
    #[derive(Debug)]
    struct Raced {
        deletes: bool,
        shared: Result<Accepted, StatusCode>,
        own: Result<Accepted, StatusCode>,
        conflicting: Result<Accepted, StatusCode>,
        foreign: Result<Accepted, StatusCode>,
    }

    fn status(r: Result<Accepted, Response>) -> Result<Accepted, StatusCode> {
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
    /// Afterwards: one create for the shared key, whose ID every thread is told, unique IDs,
    /// exactly one winning delete, nothing done to the todo after it, bob refused every time, the
    /// journal restores to a ledger that answers the same, and the request log replays: its order
    /// is the commit order. ("tested": one schedule per run; every interleaving of two requests
    /// is model-checked in `server-core`, F6 and F7.)
    #[test]
    fn concurrent_conflicting_and_duplicate_requests_keep_the_spec() {
        let path = journal_file("concurrent");
        let app = app_with(journal::open_journal(&path).unwrap());
        let first = run(&app, &request(ALICE, 1), "", create_cmd("first")).unwrap();
        let target = id_of(&first).unwrap();
        let raced = race(&app, 8, target);

        let shared: BTreeSet<u32> = raced
            .iter()
            .map(|r| id_of(r.shared.as_ref().unwrap()).unwrap())
            .collect();
        assert_eq!(shared.len(), 1, "one key, one todo, told to all: {raced:?}");
        let created_now = raced
            .iter()
            .filter(|r| matches!(r.shared, Ok(Accepted::Now(_))))
            .count();
        assert_eq!(created_now, 1, "carried out once, the others are retries");
        let mut ids = BTreeSet::from([target]);
        ids.extend(shared);
        for r in &raced {
            let own = id_of(r.own.as_ref().unwrap()).unwrap();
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
        let id = id_of(&first).unwrap();
        drop(app);

        let forged = format!(
            r#"{{"key":"{:032x}","claim":{{"by":"user","user":2,"command":{{"cmd":"delete","id":{id}}}}},"events":[{{"event":"deleted","id":{id},"by":2}},{{"event":"key_used","key":"{:032x}","claim":{{"by":"user","user":2,"command":{{"cmd":"delete","id":{id}}}}},"told":[{{"event":"deleted","id":{id},"by":2}}]}}]}}"#,
            2_u128, 2_u128
        );
        let mut file = OpenOptions::new().append(true).open(&path).unwrap();
        writeln!(file, "{forged}").unwrap();
        drop(file);

        let refused = journal::open_journal(&path).map(|_| ()).unwrap_err();
        assert_eq!(refused.to_string(), "journal line 2: Rejected(NotFound)");
        let _ignored = std::fs::remove_file(&path);
    }

    /// The same key with the same request is a retry, told the original outcome; with a
    /// different request it is refused with 422 and changes nothing; another user's use of the key
    /// is another key. Reopen undoes a complete, and the journal of all of it restores.
    #[test]
    fn a_reused_key_is_refused_and_a_done_todo_reopens() {
        let path = journal_file("reuse-reopen");
        let app = app_with(journal::open_journal(&path).unwrap());
        let send = |token, key, raw| status(run(&app, &request(token, key), "", raw));
        let first = send(ALICE, 1, create_cmd("milk")).unwrap();
        let id = id_of(&first).unwrap();
        assert_eq!(
            send(ALICE, 1, create_cmd("milk")),
            Ok(Accepted::Retry(first.told())),
            "a retry: nothing happens, told the original todo"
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
            matches!(send(BOB, 1, create_cmd("bread")), Ok(Accepted::Now(_))),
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

    // ─────────────── Write-ahead: nothing counts before it is recorded ───────────────

    fn journal_lines(path: &FsPath) -> usize {
        std::fs::read_to_string(path).unwrap().lines().count()
    }

    /// A log line that cannot be written: the request is answered 503, its journal entry is taken
    /// back, and the state is as before (also after a restart). Its retry, with the same key,
    /// is then decided afresh and carried out once; a further retry gets the same todo.
    #[test]
    fn a_record_that_cannot_be_written_changes_nothing_and_its_retry_succeeds_once() {
        let path = journal_file("unrecorded");
        let app = app_with(journal::open_journal(&path).unwrap());
        let send = |key, raw| status(run(&app, &request(ALICE, key), "", raw));
        assert!(send(1, create_cmd("milk")).is_ok());
        let before = journal_lines(&path);

        app.store.lock().unwrap().break_log(true);
        assert_eq!(
            send(2, create_cmd("bread")).map(|_| ()),
            Err(StatusCode::SERVICE_UNAVAILABLE),
            "not recorded: unavailable"
        );
        let reads = ask(&app, &request(ALICE, 0), "GET /todos", RawQuery::MyTodos);
        assert_eq!(
            reads.map(|_| ()).map_err(|r| r.status()),
            Err(StatusCode::SERVICE_UNAVAILABLE),
            "a read without its line is not answered either"
        );
        assert_eq!(
            run(&app, &HeaderMap::new(), "POST /todos", create_cmd("x"))
                .map(|_| ())
                .map_err(|r| r.status()),
            Err(StatusCode::SERVICE_UNAVAILABLE),
            "nor a border refusal"
        );
        app.store.lock().unwrap().break_log(false);

        assert_eq!(journal_lines(&path), before, "the entry was taken back");
        let milk_only = vec![(0, "milk".to_owned(), false)];
        assert_eq!(todos_of(&app, ALICE), milk_only, "nothing was applied");
        let restarted = app_with(journal::open_journal(&path).unwrap());
        assert_eq!(
            todos_of(&restarted, ALICE),
            milk_only,
            "nor survives a restart"
        );
        drop(restarted);

        let retried = send(2, create_cmd("bread")).unwrap();
        assert!(matches!(retried, Accepted::Now(_)), "decided afresh");
        let again = send(2, create_cmd("bread")).unwrap();
        assert_eq!(id_of(&again), id_of(&retried), "and only once");
        assert_eq!(journal_lines(&path), before.saturating_add(1));
        let log = log_of(&app);
        assert_eq!(
            replay::replay(log.as_bytes(), replay::empty(), GIT_SHA, None).map(|_| ()),
            Ok(()),
            "the log of what was recorded replays"
        );
        let _ignored = std::fs::remove_file(&path);
    }

    /// A journal that cannot be written (here: opened read-only): 503, nothing changed, and the
    /// request's line says `not_persisted`; the log replays.
    #[test]
    fn a_journal_write_that_fails_is_answered_503_and_changes_nothing() {
        let path = journal_file("read-only");
        drop(journal::open_journal(&path).unwrap());
        let read_only = File::open(&path).unwrap();
        let app = app_with((Ledger::default(), journal::Journal::on(read_only)));
        let sent = run(&app, &request(ALICE, 1), "", create_cmd("milk"));
        assert_eq!(
            sent.map(|_| ()).map_err(|r| r.status()),
            Err(StatusCode::SERVICE_UNAVAILABLE)
        );
        assert_eq!(todos_of(&app, ALICE), vec![], "nothing was applied");
        assert_eq!(journal_lines(&path), 0, "nothing was journaled");
        let log = log_of(&app);
        assert!(
            log.lines()
                .next()
                .unwrap()
                .contains(r#""outcome":"not_persisted""#),
            "{log}"
        );
        assert_eq!(
            replay::replay(log.as_bytes(), replay::empty(), GIT_SHA, None).map(|_| ()),
            Ok(()),
            "replayed with a failing record: nothing changes there either"
        );
        let _ignored = std::fs::remove_file(&path);
    }

    /// A log line fails and its journal entry cannot be taken back: the journal holds a request
    /// this ledger did not apply. The store fences itself (every later write is 503); after a
    /// restart the journal counts, and the client's retry is told the original outcome.
    #[test]
    fn a_journal_that_cannot_be_cut_back_fences_the_store() {
        let path = journal_file("fenced");
        let app = app_with(journal::open_journal(&path).unwrap());
        {
            let mut store = app.store.lock().unwrap();
            store.break_log(true);
            store.break_take_back();
        }
        let send = |to: &App, key, raw| status(run(to, &request(ALICE, key), "", raw));
        assert_eq!(
            send(&app, 1, create_cmd("milk")).map(|_| ()),
            Err(StatusCode::SERVICE_UNAVAILABLE)
        );
        app.store.lock().unwrap().break_log(false);
        assert_eq!(
            send(&app, 2, create_cmd("bread")).map(|_| ()),
            Err(StatusCode::SERVICE_UNAVAILABLE),
            "fenced: nothing more is committed"
        );
        assert_eq!(journal_lines(&path), 1, "the stuck entry, nothing after it");
        drop(app);

        let restarted = app_with(journal::open_journal(&path).unwrap());
        assert_eq!(
            todos_of(&restarted, ALICE),
            vec![(0, "milk".to_owned(), false)]
        );
        let retried = send(&restarted, 1, create_cmd("milk")).unwrap();
        assert!(matches!(retried, Accepted::Retry(_)), "it did happen");
        assert_eq!(id_of(&retried), Some(0), "the retry is told its todo");
        let _ignored = std::fs::remove_file(&path);
    }

    /// Over HTTP: a create and its retry both get 201 with the same ID, also after a restart; a
    /// retried complete of a todo deleted since gets the original 204.
    #[tokio::test]
    async fn a_retry_gets_the_original_answer() {
        let path = journal_file("original-answer");
        let shared = |journaled| Arc::new(app_with(journaled));
        let app = shared(journal::open_journal(&path).unwrap());
        let body = || {
            Ok(Json(CreateBody {
                title: "milk".to_owned(),
            }))
        };
        let answer = |response: Response| async move {
            let status = response.status();
            let bytes = axum::body::to_bytes(response.into_body(), 1024)
                .await
                .unwrap();
            (status, String::from_utf8_lossy(&bytes).into_owned())
        };
        let created = (StatusCode::CREATED, r#"{"id":0}"#.to_owned());
        let first = answer(create(Ax(Arc::clone(&app)), request(ALICE, 1), body()).await).await;
        assert_eq!(first, created);
        let retry = answer(create(Ax(Arc::clone(&app)), request(ALICE, 1), body()).await).await;
        assert_eq!(retry, created, "the same ID, the same status");

        let done = complete(Ax(Arc::clone(&app)), request(ALICE, 2), Ok(Path(0))).await;
        assert_eq!(done.status(), StatusCode::NO_CONTENT);
        let gone = remove(Ax(Arc::clone(&app)), request(ALICE, 3), Ok(Path(0))).await;
        assert_eq!(gone.status(), StatusCode::NO_CONTENT);
        let again = complete(Ax(Arc::clone(&app)), request(ALICE, 2), Ok(Path(0))).await;
        assert_eq!(
            again.status(),
            StatusCode::NO_CONTENT,
            "the original success"
        );
        let fresh = complete(Ax(Arc::clone(&app)), request(ALICE, 4), Ok(Path(0))).await;
        assert_eq!(
            fresh.status(),
            StatusCode::NOT_FOUND,
            "a new complete finds nothing"
        );
        drop(app);

        let restarted = shared(journal::open_journal(&path).unwrap());
        let after = answer(create(Ax(restarted), request(ALICE, 1), body()).await).await;
        assert_eq!(after, created, "after a restart too");
        let _ignored = std::fs::remove_file(&path);
    }
}
