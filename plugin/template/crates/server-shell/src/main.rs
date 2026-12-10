//! # server-shell – the thin, unproven shell
//!
//! EVERYTHING that touches the outside world happens here (HTTP, storage, secrets).
//! NOTHING that makes a business decision – only `server-core` does that.
//! Complete mediation: every write AND every read goes through the core.
//!   write: HTTP → Untrusted input → parse → `Envelope`      → `Ledger::transact` (core) → HTTP
//!   read:  HTTP → Untrusted input → parse → `QueryEnvelope` → `Ledger::query` (core)    → HTTP
//! The shell holds the core's `Ledger` in a `Mutex`, but cannot read or change it itself, and
//! cannot commit a decision made on another snapshot (see `server-core/src/ledger.rs`).
//!
//! The one unproven step of authority is [`authenticate`]: a credential on the wire becomes
//! an `Actor`. It is the only place that does so, and it is tested below.
//!
//! Storage: with `--journal <file>`, every accepted request is appended to the file as one JSON
//! line (an `Entry`: key, claimed request, events) and synced before the ledger changes; at
//! startup `Ledger::restore` rebuilds the ledger from it, deciding every entry again. Without the
//! flag nothing is persisted. The file's format and its durability are unproven and tested.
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
use serde::{Deserialize, Serialize};
use serde_json::json;
use server_core::{
    Actor, Claim, DecideError, Entry, Envelope, Event, EventKind, GuestCmd, Ledger, Outcome, Query,
    QueryEnvelope, QueryError, Request, Sessions, TodoView, UserCmd, View,
};
use std::fs::{File, OpenOptions};
use std::io::{self, BufRead, BufReader, Write};
use std::path::{Path as FsPath, PathBuf};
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

/// The core's ledger and the journal its commits are persisted to. The `Mutex` around it is how
/// the shell gets the `&mut Ledger` that `transact` needs; without one the compiler rejects
/// sharing the ledger between requests.
#[derive(Debug, Default)]
struct Store {
    ledger: Ledger,
    journal: Journal,
}

impl Store {
    /// THE COMMIT POINT – one transaction per request: decide on the transaction's snapshot,
    /// persist the entry, apply. The decision cannot be kept or committed anywhere else.
    fn execute(&mut self, envelope: &Envelope) -> io::Result<Outcome> {
        let journal = &mut self.journal;
        self.ledger.transact(|tx| {
            let decision = tx.decide(envelope);
            tx.commit(decision, |entry| journal.append(entry))
        })
    }
}

/// Where committed entries go: an append-only JSON-lines file, or nowhere.
#[derive(Debug, Default)]
struct Journal {
    file: Option<File>,
}

impl Journal {
    /// Appends one entry as one line and syncs it, before the ledger changes (write-ahead).
    fn append(&mut self, entry: &Entry) -> io::Result<()> {
        let Some(file) = &mut self.file else {
            return Ok(());
        };
        let mut line = serde_json::to_vec(&StoredEntry::from(entry))?;
        line.push(b'\n');
        file.write_all(&line)?;
        file.sync_data()
    }
}

/// Opens (or creates) a journal file and restores the ledger from it. A line that does not parse
/// or an entry the core does not decide again the same way stops the start: the file is not
/// what this core wrote.
fn open_journal(path: &FsPath) -> io::Result<Store> {
    let file = OpenOptions::new()
        .create(true)
        .read(true)
        .append(true)
        .open(path)?;
    let entries = BufReader::new(&file)
        .lines()
        .enumerate()
        .map(|(n, line)| {
            let stored: StoredEntry = serde_json::from_str(&line?)?;
            stored.parse().map_err(|what| {
                io::Error::other(format!(
                    "journal line {}: invalid {what}",
                    n.saturating_add(1)
                ))
            })
        })
        .collect::<io::Result<Vec<Entry>>>()?;
    let ledger = Ledger::restore(entries).map_err(|e| {
        io::Error::other(format!(
            "journal line {}: {:?}",
            e.entry.saturating_add(1),
            e.divergence
        ))
    })?;
    Ok(Store {
        ledger,
        journal: Journal { file: Some(file) },
    })
}

// ─────────────── The journal's file format ───────────────
// Plain data on both sides: an `Entry` is a claim, and reading one back parses every value
// through the domain's parsers. The exhaustive matches make a new `EventKind` or command
// variant a compile error here until it is stored and read back.

#[derive(Debug, Serialize, Deserialize)]
struct StoredEntry {
    key: String,
    claim: StoredClaim,
    events: Vec<StoredEvent>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "by", rename_all = "snake_case")]
enum StoredClaim {
    Guest { command: StoredCmd },
    User { user: u32, command: StoredCmd },
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "cmd", rename_all = "snake_case")]
enum StoredCmd {
    Create { title: String },
    Complete { id: u32 },
    Delete { id: u32 },
    Log { message: String },
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
enum StoredEvent {
    Created { id: u32, owner: u32, title: String },
    Completed { id: u32, by: u32 },
    Deleted { id: u32, by: u32 },
    Logged { actor: Option<u32>, message: String },
    KeyUsed { actor: Option<u32>, key: String },
}

fn key_text(key: IdempotencyKey) -> String {
    format!("{:032x}", key.get())
}

fn parse_key(raw: String) -> Result<IdempotencyKey, &'static str> {
    Untrusted::new(raw).parse().map_err(|_malformed| "key")
}

fn parse_title(raw: String) -> Result<Title, &'static str> {
    Untrusted::new(raw).parse().map_err(|_invalid| "title")
}

fn todo_id(raw: u32) -> TodoId {
    match Untrusted::new(raw).parse() {
        Ok(id) => id,
        Err(never) => match never {},
    }
}

fn user_id(raw: u32) -> UserId {
    match Untrusted::new(raw).parse() {
        Ok(id) => id,
        Err(never) => match never {},
    }
}

impl From<&UserCmd> for StoredCmd {
    fn from(cmd: &UserCmd) -> Self {
        match cmd {
            UserCmd::Create { title } => Self::Create {
                title: title.as_str().to_owned(),
            },
            UserCmd::Complete { id } => Self::Complete { id: id.get() },
            UserCmd::Delete { id } => Self::Delete { id: id.get() },
            UserCmd::Log { message } => Self::Log {
                message: message.clone(),
            },
        }
    }
}

impl From<&EventKind> for StoredEvent {
    fn from(e: &EventKind) -> Self {
        match e {
            EventKind::Created { id, owner, title } => Self::Created {
                id: id.get(),
                owner: owner.get(),
                title: title.as_str().to_owned(),
            },
            EventKind::Completed { id, by } => Self::Completed {
                id: id.get(),
                by: by.get(),
            },
            EventKind::Deleted { id, by } => Self::Deleted {
                id: id.get(),
                by: by.get(),
            },
            EventKind::Logged { actor, message } => Self::Logged {
                actor: actor.map(UserId::get),
                message: message.clone(),
            },
            EventKind::KeyUsed { actor, key } => Self::KeyUsed {
                actor: actor.map(UserId::get),
                key: key_text(*key),
            },
        }
    }
}

impl From<&Entry> for StoredEntry {
    fn from(entry: &Entry) -> Self {
        let claim = match &entry.claim {
            Claim::Guest(GuestCmd::Log { message }) => StoredClaim::Guest {
                command: StoredCmd::Log {
                    message: message.clone(),
                },
            },
            Claim::User(user, cmd) => StoredClaim::User {
                user: user.get(),
                command: cmd.into(),
            },
        };
        Self {
            key: key_text(entry.key),
            claim,
            events: entry.events.iter().map(StoredEvent::from).collect(),
        }
    }
}

impl StoredCmd {
    fn parse(self) -> Result<UserCmd, &'static str> {
        Ok(match self {
            Self::Create { title } => UserCmd::Create {
                title: parse_title(title)?,
            },
            Self::Complete { id } => UserCmd::Complete { id: todo_id(id) },
            Self::Delete { id } => UserCmd::Delete { id: todo_id(id) },
            Self::Log { message } => UserCmd::Log { message },
        })
    }
}

impl StoredEvent {
    fn parse(self) -> Result<EventKind, &'static str> {
        Ok(match self {
            Self::Created { id, owner, title } => EventKind::Created {
                id: todo_id(id),
                owner: user_id(owner),
                title: parse_title(title)?,
            },
            Self::Completed { id, by } => EventKind::Completed {
                id: todo_id(id),
                by: user_id(by),
            },
            Self::Deleted { id, by } => EventKind::Deleted {
                id: todo_id(id),
                by: user_id(by),
            },
            Self::Logged { actor, message } => EventKind::Logged {
                actor: actor.map(user_id),
                message,
            },
            Self::KeyUsed { actor, key } => EventKind::KeyUsed {
                actor: actor.map(user_id),
                key: parse_key(key)?,
            },
        })
    }
}

impl StoredEntry {
    fn parse(self) -> Result<Entry, &'static str> {
        let claim = match self.claim {
            StoredClaim::Guest { command } => match command.parse()? {
                UserCmd::Log { message } => Claim::Guest(GuestCmd::Log { message }),
                UserCmd::Create { .. } | UserCmd::Complete { .. } | UserCmd::Delete { .. } => {
                    return Err("guest command");
                }
            },
            StoredClaim::User { user, command } => Claim::User(user_id(user), command.parse()?),
        };
        Ok(Entry {
            key: parse_key(self.key)?,
            claim,
            events: self
                .events
                .into_iter()
                .map(StoredEvent::parse)
                .collect::<Result<_, _>>()?,
        })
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
    let committed = {
        let mut store = lock(app)?;
        let committed = store.execute(&envelope);
        // Logged while the store is locked, so the log order is the order of execution: replay
        // depends on it. `Secret` and `Untrusted` redact themselves in `Debug`.
        tracing::info!(git_sha = GIT_SHA, input = ?envelope, outcome = ?committed, "request");
        committed
    };
    match committed {
        Ok(Ok(events)) => Ok(events),
        Ok(Err(e)) => {
            let code = match e {
                DecideError::NotFound => StatusCode::NOT_FOUND,
                DecideError::IdSpaceExhausted => StatusCode::INSUFFICIENT_STORAGE,
            };
            Err(code.into_response())
        }
        // Not persisted, so not applied: the client may retry with the same key.
        Err(_not_persisted) => Err(StatusCode::SERVICE_UNAVAILABLE.into_response()),
    }
}

/// Every read: authenticate, build the `QueryEnvelope`, ask the core. Guests read nothing.
fn ask(app: &App, headers: &HeaderMap, q: Query) -> Result<View, Response> {
    let Actor::User(reader) = authenticate(&app.sessions, headers) else {
        return Err(StatusCode::UNAUTHORIZED.into_response());
    };
    let envelope = QueryEnvelope { reader, query: q };
    let answer = lock(app)?.ledger.query(&envelope);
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
            let created = events.iter().find_map(|e| match e.kind() {
                EventKind::Created { id, .. } => Some(id.get()),
                EventKind::Completed { .. }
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

/// `server-shell [--journal <file>]`.
fn journal_path() -> io::Result<Option<PathBuf>> {
    let mut args = std::env::args_os().skip(1);
    match (args.next(), args.next(), args.next()) {
        (None, _, _) => Ok(None),
        (Some(flag), Some(path), None) if flag == "--journal" => Ok(Some(path.into())),
        (Some(_), _, _) => Err(io::Error::other("usage: server-shell [--journal <file>]")),
    }
}

#[tokio::main]
async fn main() -> io::Result<()> {
    tracing_subscriber::fmt().json().flatten_event(true).init();

    // Demo sessions. Real app: issue tokens at login, store only hashes.
    let mut sessions = Sessions::default();
    sessions.insert(Secret::new("alice-token".to_owned()), UserId::from_raw(1));
    sessions.insert(Secret::new("bob-token".to_owned()), UserId::from_raw(2));

    let store = match journal_path()? {
        Some(path) => open_journal(&path)?,
        None => Store::default(),
    };
    let app: Shared = Arc::new(App {
        sessions,
        store: Mutex::new(store),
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
    use std::collections::BTreeSet;
    use std::thread;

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

    // ─────────────── The store under concurrency, and its journal ───────────────

    const ALICE: &str = "alice-token";
    const BOB: &str = "bob-token";

    fn app_with(store: Store) -> App {
        let mut sessions = Sessions::default();
        sessions.insert(Secret::new(ALICE.to_owned()), UserId::from_raw(1));
        sessions.insert(Secret::new(BOB.to_owned()), UserId::from_raw(2));
        App {
            sessions,
            store: Mutex::new(store),
        }
    }

    fn request(token: &str, key: u128) -> HeaderMap {
        let mut headers = with_authorization(format!("Bearer {token}").as_bytes());
        headers.insert(
            "idempotency-key",
            HeaderValue::from_str(&format!("{key:032x}")).unwrap(),
        );
        headers
    }

    fn create_cmd(title: &str) -> UserCmd {
        UserCmd::Create {
            title: Untrusted::new(title.to_owned()).parse().unwrap(),
        }
    }

    fn created_id(events: &[Event]) -> Option<u32> {
        events.iter().find_map(|e| match e.kind() {
            EventKind::Created { id, .. } => Some(id.get()),
            EventKind::Completed { .. }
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
            Query::MyTodos,
        ) {
            Ok(View::Todos(items)) => items
                .iter()
                .map(|v| (v.id.get(), v.title.as_str().to_owned(), v.done))
                .collect(),
            Ok(View::Todo(_)) | Err(_) => panic!("the list query answers with a list"),
        }
    }

    /// A fresh journal file for one test.
    fn journal_file(name: &str) -> PathBuf {
        let path =
            std::env::temp_dir().join(format!("zdack-journal-{name}-{}.jsonl", std::process::id()));
        let _ignored = std::fs::remove_file(&path);
        path
    }

    fn read_journal(path: &FsPath) -> Vec<Entry> {
        std::fs::read_to_string(path)
            .unwrap()
            .lines()
            .map(|line| {
                serde_json::from_str::<StoredEntry>(line)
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
    fn race(app: &App, threads: u128, target: TodoId) -> Vec<Raced> {
        thread::scope(|scope| {
            let handles: Vec<_> = (0..threads)
                .map(|t| {
                    scope.spawn(move || {
                        let deletes = t % 2 == 1;
                        let cmd = if deletes {
                            UserCmd::Delete { id: target }
                        } else {
                            UserCmd::Complete { id: target }
                        };
                        let bob_deletes = UserCmd::Delete { id: target };
                        Raced {
                            deletes,
                            shared: status(run(app, &request(ALICE, 100), create_cmd("shared"))),
                            own: status(run(
                                app,
                                &request(ALICE, t.saturating_add(200)),
                                create_cmd("own"),
                            )),
                            conflicting: status(run(
                                app,
                                &request(ALICE, t.saturating_add(300)),
                                cmd,
                            )),
                            foreign: status(run(
                                app,
                                &request(BOB, t.saturating_add(400)),
                                bob_deletes,
                            )),
                        }
                    })
                })
                .collect();
            handles.into_iter().map(|h| h.join().unwrap()).collect()
        })
    }

    /// The journal holds every key at most once, and nothing touches `target` after its delete.
    fn check_journal(journal: &[Entry], target: TodoId) {
        let keys: BTreeSet<_> = journal.iter().map(|e| e.key).collect();
        assert_eq!(keys.len(), journal.len(), "every key is journaled once");
        let touches = |k: &EventKind| match k {
            EventKind::Completed { id, .. } | EventKind::Deleted { id, .. } => *id == target,
            EventKind::Created { .. } | EventKind::Logged { .. } | EventKind::KeyUsed { .. } => {
                false
            }
        };
        let mut after_delete = journal
            .iter()
            .flat_map(|e| &e.events)
            .skip_while(|k| !matches!(k, EventKind::Deleted { id, .. } if *id == target))
            .skip(1);
        assert!(!after_delete.any(touches), "nothing happens after a delete");
    }

    /// N threads at once against the real store, with duplicate and conflicting requests.
    /// Afterwards: one create for the shared key, unique IDs, exactly one winning delete, nothing
    /// done to the todo after it, bob refused every time, and the journal restores to a ledger
    /// that answers the same. ("tested": one schedule per run; every interleaving of two
    /// requests is model-checked in `server-core`.)
    #[test]
    fn concurrent_conflicting_and_duplicate_requests_keep_the_spec() {
        let path = journal_file("concurrent");
        let app = app_with(open_journal(&path).unwrap());
        let first = run(&app, &request(ALICE, 1), create_cmd("first")).unwrap();
        let target = created_id(&first).unwrap();
        let raced = race(&app, 8, todo_id(target));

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
        check_journal(&read_journal(&path), todo_id(target));

        let listed = todos_of(&app, ALICE);
        let ids_left: Vec<u32> = ids.into_iter().filter(|id| *id != target).collect();
        let listed_ids: Vec<u32> = listed.iter().map(|(id, _, _)| *id).collect();
        assert_eq!(
            listed_ids, ids_left,
            "every created todo but the deleted one"
        );

        let restored = app_with(open_journal(&path).unwrap());
        assert_eq!(
            todos_of(&restored, ALICE),
            listed,
            "the journal restores alice's"
        );
        assert_eq!(todos_of(&restored, BOB), todos_of(&app, BOB), "and bob's");
        let _ignored = std::fs::remove_file(&path);
    }

    /// A journal entry the core does not decide the same way stops the start: here a line that
    /// claims bob deleted alice's todo.
    #[test]
    fn a_forged_journal_line_does_not_restore() {
        let path = journal_file("forged");
        let app = app_with(open_journal(&path).unwrap());
        let first = run(&app, &request(ALICE, 1), create_cmd("mine")).unwrap();
        let id = created_id(&first).unwrap();
        drop(app);

        let forged = format!(
            r#"{{"key":"{:032x}","claim":{{"by":"user","user":2,"command":{{"cmd":"delete","id":{id}}}}},"events":[{{"event":"deleted","id":{id},"by":2}},{{"event":"key_used","actor":2,"key":"{:032x}"}}]}}"#,
            2_u128, 2_u128
        );
        let mut file = OpenOptions::new().append(true).open(&path).unwrap();
        writeln!(file, "{forged}").unwrap();
        drop(file);

        let refused = open_journal(&path).map(|_| ()).unwrap_err();
        assert_eq!(refused.to_string(), "journal line 2: Rejected(NotFound)");
        let _ignored = std::fs::remove_file(&path);
    }
}
