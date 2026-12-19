//! The border: every value that enters from outside becomes a domain value here, and only here.
//!
//! One set of parsers for every way in: an HTTP request, a journal line read back at startup,
//! a request-log line read back by `replay`. A logged or journaled input is the parsed value
//! written down (`RawCmd::from`), and reading it back runs the same functions an HTTP request
//! does ([`command`], [`parse_key`], [`claim`]), so replay cannot accept anything the border
//! would refuse, and what it rebuilds is what the core received.

use axum::{
    http::StatusCode,
    response::{IntoResponse, Response},
};
use domain::{IdempotencyKey, Title, TitleError, TodoId, Untrusted, UserId};
use serde::{Deserialize, Serialize};
use server_core::{Claim, EventKind, GuestCmd, Query, UserCmd};

/// Why a request was refused at the border, before it reached the core. Logged by name; the
/// raw value that was refused is not (it is untrusted, and may be personal data).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Reject {
    /// The body or the path did not have the expected shape (axum's extractors refused it).
    BadRequest,
    /// A mutating request without an `Idempotency-Key` header.
    MissingKey,
    /// An `Idempotency-Key` that is not 32 hex digits.
    MalformedKey,
    /// An empty title.
    TitleEmpty,
    /// A title longer than `Title::MAX_CHARS`.
    TitleTooLong,
    /// A guest asked for something only a logged-in user may do.
    LoginRequired,
}

impl Reject {
    /// The response a client gets for it.
    pub(crate) fn response(self) -> Response {
        match self {
            Self::BadRequest => (StatusCode::BAD_REQUEST, "bad request").into_response(),
            Self::MissingKey => {
                (StatusCode::BAD_REQUEST, "missing Idempotency-Key").into_response()
            }
            Self::MalformedKey => {
                (StatusCode::BAD_REQUEST, "malformed Idempotency-Key").into_response()
            }
            Self::TitleEmpty => {
                (StatusCode::UNPROCESSABLE_ENTITY, "title must not be empty").into_response()
            }
            Self::TitleTooLong => {
                (StatusCode::UNPROCESSABLE_ENTITY, "title is too long").into_response()
            }
            Self::LoginRequired => StatusCode::UNAUTHORIZED.into_response(),
        }
    }

    /// Its name, as the log writes it.
    pub(crate) const fn name(self) -> &'static str {
        match self {
            Self::BadRequest => "bad_request",
            Self::MissingKey => "missing_key",
            Self::MalformedKey => "malformed_key",
            Self::TitleEmpty => "title_empty",
            Self::TitleTooLong => "title_too_long",
            Self::LoginRequired => "login_required",
        }
    }
}

/// A command as it arrives, before parsing: from an HTTP route and body, or written down in the
/// journal and the request log. The exhaustive matches make a new `UserCmd` variant a compile
/// error here until it can be written down and read back.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "cmd", rename_all = "snake_case")]
pub(crate) enum RawCmd {
    Create { title: String },
    Complete { id: u32 },
    Reopen { id: u32 },
    Delete { id: u32 },
    Log { message: String },
}

/// A read as it arrives, before parsing.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "query", rename_all = "snake_case")]
pub(crate) enum RawQuery {
    MyTodos,
    Todo { id: u32 },
}

/// An event as the journal and the request log write it: plain data on both sides. A key's record
/// holds what its request was told, so a retry, even after a restart, is told it again.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub(crate) enum StoredEvent {
    Created {
        id: u32,
        owner: u32,
        title: String,
    },
    Completed {
        id: u32,
        by: u32,
    },
    Reopened {
        id: u32,
        by: u32,
    },
    Deleted {
        id: u32,
        by: u32,
    },
    Logged {
        actor: Option<u32>,
        message: String,
    },
    KeyUsed {
        key: String,
        claim: StoredClaim,
        told: Vec<StoredEvent>,
    },
}

/// A claim as the journal and a key record write it: who asked (a guest, or the user it names)
/// and the command.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "by", rename_all = "snake_case")]
pub(crate) enum StoredClaim {
    Guest { command: RawCmd },
    User { user: u32, command: RawCmd },
}

impl From<&Claim> for StoredClaim {
    fn from(claim: &Claim) -> Self {
        match claim_text(claim) {
            (None, command) => Self::Guest { command },
            (Some(user), command) => Self::User { user, command },
        }
    }
}

impl StoredClaim {
    /// The claim read back, every value through the border's parsers.
    pub(crate) fn parse(self) -> Result<Claim, Reject> {
        match self {
            Self::Guest { command } => claim(None, command),
            Self::User { user, command } => claim(Some(user), command),
        }
    }
}

/// THE key parser: an `Idempotency-Key` header, a journal line and a log line all go through it.
pub(crate) fn parse_key(raw: String) -> Result<IdempotencyKey, Reject> {
    Untrusted::new(raw)
        .parse()
        .map_err(|_malformed| Reject::MalformedKey)
}

/// A key written down, in the form [`parse_key`] reads back.
pub(crate) fn key_text(key: IdempotencyKey) -> String {
    format!("{:032x}", key.get())
}

/// THE title parser.
pub(crate) fn parse_title(raw: String) -> Result<Title, Reject> {
    Untrusted::new(raw).parse().map_err(|e| match e {
        TitleError::Empty => Reject::TitleEmpty,
        TitleError::TooLong => Reject::TitleTooLong,
    })
}

pub(crate) fn todo_id(raw: u32) -> TodoId {
    match Untrusted::new(raw).parse() {
        Ok(id) => id,
        Err(never) => match never {},
    }
}

pub(crate) fn user_id(raw: u32) -> UserId {
    match Untrusted::new(raw).parse() {
        Ok(id) => id,
        Err(never) => match never {},
    }
}

/// THE command parser.
pub(crate) fn command(raw: RawCmd) -> Result<UserCmd, Reject> {
    Ok(match raw {
        RawCmd::Create { title } => UserCmd::Create {
            title: parse_title(title)?,
        },
        RawCmd::Complete { id } => UserCmd::Complete { id: todo_id(id) },
        RawCmd::Reopen { id } => UserCmd::Reopen { id: todo_id(id) },
        RawCmd::Delete { id } => UserCmd::Delete { id: todo_id(id) },
        RawCmd::Log { message } => UserCmd::Log { message },
    })
}

/// THE query parser.
pub(crate) fn query(raw: RawQuery) -> Query {
    match raw {
        RawQuery::MyTodos => Query::MyTodos,
        RawQuery::Todo { id } => Query::Todo { id: todo_id(id) },
    }
}

/// What a guest may ask for: only to log. The one rule both for a live request (no
/// `Authenticated`) and for a claim read back without a user.
pub(crate) fn guest_cmd(cmd: UserCmd) -> Result<GuestCmd, Reject> {
    match cmd {
        UserCmd::Log { message } => Ok(GuestCmd::Log { message }),
        UserCmd::Create { .. }
        | UserCmd::Complete { .. }
        | UserCmd::Reopen { .. }
        | UserCmd::Delete { .. } => Err(Reject::LoginRequired),
    }
}

/// A claim read back: who asked (`None` = a guest) and the command, parsed.
pub(crate) fn claim(user: Option<u32>, cmd: RawCmd) -> Result<Claim, Reject> {
    let cmd = command(cmd)?;
    Ok(match user {
        Some(user) => Claim::User(user_id(user), cmd),
        None => Claim::Guest(guest_cmd(cmd)?),
    })
}

/// A claim written down: who asked and the command, in the form [`claim`] reads back.
pub(crate) fn claim_text(claim: &Claim) -> (Option<u32>, RawCmd) {
    match claim {
        Claim::Guest(GuestCmd::Log { message }) => (
            None,
            RawCmd::Log {
                message: message.clone(),
            },
        ),
        Claim::User(user, cmd) => (Some(user.get()), cmd.into()),
    }
}

impl From<&UserCmd> for RawCmd {
    fn from(cmd: &UserCmd) -> Self {
        match cmd {
            UserCmd::Create { title } => Self::Create {
                title: title.as_str().to_owned(),
            },
            UserCmd::Complete { id } => Self::Complete { id: id.get() },
            UserCmd::Reopen { id } => Self::Reopen { id: id.get() },
            UserCmd::Delete { id } => Self::Delete { id: id.get() },
            UserCmd::Log { message } => Self::Log {
                message: message.clone(),
            },
        }
    }
}

impl From<Query> for RawQuery {
    fn from(q: Query) -> Self {
        match q {
            Query::MyTodos => Self::MyTodos,
            Query::Todo { id } => Self::Todo { id: id.get() },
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
            EventKind::Reopened { id, by } => Self::Reopened {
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
            EventKind::KeyUsed { key, claim, told } => Self::KeyUsed {
                key: key_text(*key),
                claim: claim.into(),
                told: told.iter().map(Self::from).collect(),
            },
        }
    }
}

impl StoredEvent {
    /// The event read back, every value through the border's parsers.
    pub(crate) fn parse(self) -> Result<EventKind, Reject> {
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
            Self::Reopened { id, by } => EventKind::Reopened {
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
            Self::KeyUsed { key, claim, told } => EventKind::KeyUsed {
                key: parse_key(key)?,
                claim: claim.parse()?,
                told: told
                    .into_iter()
                    .map(Self::parse)
                    .collect::<Result<_, _>>()?,
            },
        })
    }
}
