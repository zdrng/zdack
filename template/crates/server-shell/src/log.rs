//! The request log: one JSON line per request, on stdout (diagnostics go to stderr).
//!
//! A line that reached the core is a replayable input: what the core received (the actor as
//! `authenticate` resolved it, never the token; the idempotency key; the parsed command or
//! query) and what it answered (the events, what a retry was told again, or why it refused), as
//! plain data. A command's line is its `server_core::Record` written down, and part of that
//! record: it is written before the request counts (`store.rs`). `replay` reads the input back
//! through the border's parsers (`wire.rs`) and reruns it through the core. A request refused at
//! the border never reached the core: its line names the route and the reason, and holds nothing
//! to replay. No response goes out before its line is written.
//!
//! ```json
//! {"git_sha":"3f9c2ab","logged_at_ms":1796824613088,"record":"command",
//!  "input":{"actor":2,"key":"0000…0003","command":{"cmd":"complete","id":0}},
//!  "outcome":{"refused":"not_found"}}
//! {"git_sha":"3f9c2ab","logged_at_ms":1796824613089,"record":"command",
//!  "input":{"actor":1,"key":"0000…0001","command":{"cmd":"create","title":"Buy milk"}},
//!  "outcome":{"retry":[{"event":"created","id":0,"owner":1,"title":"Buy milk"}]}}
//! {"git_sha":"3f9c2ab","logged_at_ms":1796824613090,"record":"query",
//!  "input":{"actor":1,"query":{"query":"my_todos"}},"outcome":{"todos":[0,2]}}
//! {"git_sha":"3f9c2ab","logged_at_ms":1796824613091,"record":"refused",
//!  "route":"POST /todos","actor":null,"reason":"missing_key"}
//! ```
//!
//! What a line holds of people: user IDs, todo IDs, titles (in a create's input and in its
//! `created` event) and log messages. A read's line holds the IDs it answered with, never the
//! titles. Tokens are never in it: the input is built from the `Envelope`, which holds the
//! resolved user only. Untrusted values are never in it: a refused request's line names the
//! reason, not the value. Treat the log as personal data (access, retention); pseudonymize user
//! IDs and titles before it leaves the operators' store.

use crate::wire::{
    RawCmd, RawQuery, Reject, StoredEvent, claim, claim_text, key_text, parse_key, query, user_id,
};
use domain::{IdempotencyKey, UserId};
use serde::{Deserialize, Serialize};
use server_core::{
    Accepted, Claim, DecideError, EventKind, Outcome, Query, QueryEnvelope, QueryError, View,
};
use std::io::{self, Write};

/// One line of the request log.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Line {
    /// The commit of the binary (and so of the core) that wrote it.
    pub(crate) git_sha: String,
    /// When the shell wrote it, milliseconds since the Unix epoch. For operators; the line order,
    /// not this, is the commit order, and the core never sees it.
    pub(crate) logged_at_ms: u64,
    #[serde(flatten)]
    pub(crate) record: Logged,
}

/// Only the sha of a line: read first, so a line of another build is reported as that, whatever
/// its format.
#[derive(Debug, Deserialize)]
pub(crate) struct Sha {
    pub(crate) git_sha: String,
}

/// What a line records.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "record", rename_all = "snake_case")]
pub(crate) enum Logged {
    /// A request the core decided.
    Command {
        input: CommandInput,
        outcome: CommandOutcome,
    },
    /// A read the core answered.
    Query {
        input: QueryInput,
        outcome: QueryOutcome,
    },
    /// A request refused at the border. Nothing reached the core; nothing to replay.
    Refused {
        route: String,
        actor: Option<u32>,
        reason: Reject,
    },
}

/// A request as the core received it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct CommandInput {
    /// The user `authenticate` resolved, `None` for a guest.
    pub(crate) actor: Option<u32>,
    pub(crate) key: String,
    pub(crate) command: RawCmd,
}

/// What the core decided, as plain data.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum CommandOutcome {
    /// Carried out: the events, in order.
    Events(Vec<StoredEvent>),
    /// A retry: nothing carried out, told again what the request it repeats was told.
    Retry(Vec<StoredEvent>),
    /// Refused by the core.
    Refused(Refusal),
    /// Its record could not be written (the journal entry): nothing changed, nothing was
    /// answered (503). Written after the fact, when the log still works.
    NotPersisted,
}

/// Why the core refused a request (`DecideError`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Refusal {
    NotFound,
    IdSpaceExhausted,
    KeyReused,
}

/// A read as the core received it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct QueryInput {
    /// The reader `authenticate` resolved (guests read nothing).
    pub(crate) actor: u32,
    pub(crate) query: RawQuery,
}

/// What the core answered: the IDs of the todos in the view, never their content.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum QueryOutcome {
    /// A list of todos.
    Todos(Vec<u32>),
    /// One todo.
    Todo(u32),
    /// No answer.
    Refused(ReadRefusal),
}

/// Why the core gave no answer (`QueryError`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ReadRefusal {
    NotFound,
}

impl CommandInput {
    /// What the core received, written down: the key and the claim.
    pub(crate) fn of(key: IdempotencyKey, claim: &Claim) -> Self {
        let (actor, command) = claim_text(claim);
        Self {
            actor,
            key: key_text(key),
            command,
        }
    }

    /// Read back through the border's parsers: the key and the claim the core received.
    pub(crate) fn parse(self) -> Result<(IdempotencyKey, Claim), Reject> {
        Ok((parse_key(self.key)?, claim(self.actor, self.command)?))
    }
}

impl CommandOutcome {
    /// A commit's result written down; `Err` is a record that could not be written.
    pub(crate) fn of<E>(committed: &Result<Outcome, E>) -> Self {
        match committed {
            Ok(outcome) => Self::recorded(&outcome.as_ref().map(Accepted::kinds).map_err(|e| *e)),
            Err(_) => Self::NotPersisted,
        }
    }

    /// What a record says the core decided, written down.
    pub(crate) fn recorded(outcome: &Result<Accepted<EventKind>, DecideError>) -> Self {
        let stored = |events: &[EventKind]| events.iter().map(StoredEvent::from).collect();
        match outcome {
            Ok(Accepted::Now(events)) => Self::Events(stored(events)),
            Ok(Accepted::Retry(told)) => Self::Retry(stored(told)),
            Err(DecideError::NotFound) => Self::Refused(Refusal::NotFound),
            Err(DecideError::IdSpaceExhausted) => Self::Refused(Refusal::IdSpaceExhausted),
            Err(DecideError::KeyReused) => Self::Refused(Refusal::KeyReused),
        }
    }

    /// Whether the request changed the state (so an incident test's history needs it).
    pub(crate) fn changed(&self) -> bool {
        matches!(self, Self::Events(events) if !events.is_empty())
    }
}

impl QueryInput {
    /// What the core received, written down.
    pub(crate) fn of(q: &QueryEnvelope) -> Self {
        Self {
            actor: q.reader.user().get(),
            query: q.query.into(),
        }
    }

    /// Read back through the border's parsers: the reader and the query.
    pub(crate) fn parse(self) -> (UserId, Query) {
        (user_id(self.actor), query(self.query))
    }
}

impl QueryOutcome {
    /// An answer written down: only the IDs.
    pub(crate) fn of(answer: &Result<View, QueryError>) -> Self {
        match answer {
            Ok(View::Todos(items)) => Self::Todos(items.iter().map(|v| v.id.get()).collect()),
            Ok(View::Todo(item)) => Self::Todo(item.id.get()),
            Err(QueryError::NotFound) => Self::Refused(ReadRefusal::NotFound),
        }
    }
}

/// Where log lines go.
#[derive(Debug)]
pub(crate) enum Sink {
    /// Standard output, one line per `write_all` (stdout is line-buffered).
    Stdout,
    /// Memory, for tests; while `broken`, every write fails, as a closed pipe or a full disk.
    #[cfg(test)]
    Memory { bytes: Vec<u8>, broken: bool },
}

impl Sink {
    /// Writes one line.
    pub(crate) fn write(&mut self, line: &Line) -> io::Result<()> {
        let mut bytes = serde_json::to_vec(line)?;
        bytes.push(b'\n');
        match self {
            Self::Stdout => io::stdout().lock().write_all(&bytes),
            #[cfg(test)]
            Self::Memory { broken: true, .. } => Err(io::Error::other("log sink broken (test)")),
            #[cfg(test)]
            Self::Memory {
                bytes: buffer,
                broken: false,
            } => {
                buffer.extend_from_slice(&bytes);
                Ok(())
            }
        }
    }
}
