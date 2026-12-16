//! The store: the core's ledger, its journal and the request log, behind one `Mutex` in `App`.
//!
//! Its fields are private to this module, so the handlers reach the ledger only through
//! [`Store::execute`] and [`Store::ask`], and each of those writes its log line in the same
//! `&mut Store` borrow as the commit or the read. The borrow comes from the `Mutex` guard, so no
//! other request can commit between a commit and its line: **the log order is the commit order**.
//! The model checker's F7 shows what that prevents (a store that logs after unlocking is caught),
//! and `concurrent_conflicting_and_duplicate_requests_keep_the_spec` replays the log of racing
//! threads.

use crate::journal::Journal;
use crate::log::{CommandInput, CommandOutcome, Line, QueryInput, QueryOutcome, Record, Sink};
use crate::wire::Reject;
use domain::UserId;
use server_core::{Envelope, Ledger, Outcome, QueryEnvelope, QueryError, View};
use std::io;
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Debug)]
pub(crate) struct Store {
    ledger: Ledger,
    journal: Journal,
    log: Sink,
}

impl Store {
    pub(crate) const fn new(ledger: Ledger, journal: Journal, log: Sink) -> Self {
        Self {
            ledger,
            journal,
            log,
        }
    }

    /// THE COMMIT POINT – one transaction per request: decide on the transaction's snapshot,
    /// persist the entry, apply; then its log line, before the lock is released. The decision
    /// cannot be kept or committed anywhere else.
    pub(crate) fn execute(&mut self, envelope: &Envelope) -> io::Result<Outcome> {
        let journal = &mut self.journal;
        let committed = self.ledger.transact(|tx| {
            let decision = tx.decide(envelope);
            tx.commit(decision, |entry| journal.append(entry))
        });
        if let Err(e) = &committed {
            tracing::error!(error = %e, "journal entry not written; nothing changed");
        }
        self.write(Record::Command {
            input: CommandInput::of(envelope),
            outcome: CommandOutcome::of(&committed),
        });
        committed
    }

    /// THE READ POINT – the core answers; the line holds the IDs of the answer, not its content.
    pub(crate) fn ask(&mut self, q: &QueryEnvelope) -> Result<View, QueryError> {
        let answer = self.ledger.query(q);
        self.write(Record::Query {
            input: QueryInput::of(q),
            outcome: QueryOutcome::of(&answer),
        });
        answer
    }

    /// A request refused at the border: its line names the route and the reason, nothing else.
    pub(crate) fn refused(&mut self, route: &str, actor: Option<UserId>, reason: Reject) {
        self.write(Record::Refused {
            route: route.to_owned(),
            actor: actor.map(UserId::get),
            reason,
        });
    }

    /// Writes one log line. A line that cannot be written is reported on stderr; the request
    /// stands (the journal, not the log, is the truth). A replay stops at the first later line
    /// that depended on the missing one; a gap nothing depended on goes unnoticed.
    fn write(&mut self, record: Record) {
        let line = Line {
            git_sha: crate::GIT_SHA.to_owned(),
            logged_at_ms: wall_clock_ms(),
            record,
        };
        if let Err(e) = self.log.write(&line) {
            tracing::error!(error = %e, "request log line not written");
        }
    }

    /// The log written so far, for tests.
    #[cfg(test)]
    pub(crate) fn log_text(&self) -> String {
        match &self.log {
            Sink::Stdout => String::new(),
            Sink::Memory(bytes) => String::from_utf8_lossy(bytes).into_owned(),
        }
    }
}

/// The wall clock, for the log line only.
#[expect(
    clippy::disallowed_methods,
    reason = "the shell reads the clock; this time is log metadata for operators, never an input of the core"
)]
fn wall_clock_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| {
            u64::try_from(since.as_millis()).unwrap_or(u64::MAX)
        })
}
