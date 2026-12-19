//! The store: the core's ledger, its journal and the request log, behind one `Mutex` in `App`.
//!
//! Its fields are private to this module, so the handlers reach the ledger only through
//! [`Store::execute`] and [`Store::ask`]. **Nothing counts before it is recorded:** a decision is
//! only data until its commit, and `Tx::commit` hands its `Record` to [`write_ahead`] first,
//! applies the decision only when that succeeded, and only then returns the outcome the handler
//! answers with. So the order is decide → record (the journal entry, then the log line) → apply
//! → answer, and it is the core's: a handler cannot apply or answer a request whose record
//! failed (`Tx::commit`, trybuild case `unrecorded_answer`). A read is answered only once its line
//! is written, too (`Ledger::query`), and a border refusal only once its line is.
//!
//! The record has two parts with two jobs: the journal (synced to disk, kept forever, restored
//! at startup) and the log line (every request, for operators and replay, with its own
//! retention). Both must be written before the request counts. The journal goes first because it
//! can be taken back: when the log line fails after the entry was written, the entry is cut off
//! again, so a failed record leaves nothing behind (U7 in the spec). The log line goes last; once
//! it is written, the request has happened. If the entry cannot be taken back, the journal holds
//! a request this ledger did not apply: the store is **fenced** and commits nothing more until a
//! restart restores the ledger from the journal (the request then counts, and the client's retry
//! with the same key is told its original outcome).
//!
//! All of it happens in the same `&mut Store` borrow, which comes from the `Mutex` guard, so no
//! other request can commit between a commit and its line: **the log order is the commit order**.
//! The model checker's F7 shows what that prevents (a store that logs after unlocking is caught),
//! its P13 and U7 what the write-ahead order prevents (a store that applies before recording, one
//! that answers after a failed record, one that keeps the entry of a failed record), and
//! `concurrent_conflicting_and_duplicate_requests_keep_the_spec` replays the log of racing
//! threads.

use crate::journal::Journal;
use crate::log::{CommandInput, CommandOutcome, Line, Logged, QueryInput, QueryOutcome, Sink};
use crate::wire::Reject;
use domain::UserId;
use server_core::{Claim, Envelope, Ledger, Outcome, QueryEnvelope, QueryError, Record, View};
use std::io;
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Debug)]
pub(crate) struct Store {
    ledger: Ledger,
    journal: Journal,
    log: Sink,
    /// Set when a journal entry could not be taken back: from then on, nothing is committed.
    fenced: bool,
}

/// Why a request was not carried out: its record could not be written. Nothing of it was
/// applied or answered; the client gets 503 and retries with the same key.
#[derive(Debug)]
pub(crate) enum Unrecorded {
    /// The journal entry could not be written; nothing of it is in the journal.
    Journal(io::Error),
    /// The log line could not be written; the journal entry written before it was taken back.
    Log(io::Error),
    /// A write failed (the first error), and so did cutting the journal back to where it was
    /// (the second): the journal may hold what this ledger did not apply. The store fences
    /// itself.
    Stuck(io::Error, io::Error),
    /// The store is fenced since an earlier `Stuck`: it commits nothing until a restart.
    Fenced,
}

impl Store {
    pub(crate) const fn new(ledger: Ledger, journal: Journal, log: Sink) -> Self {
        Self {
            ledger,
            journal,
            log,
            fenced: false,
        }
    }

    /// THE COMMIT POINT – one transaction per request: decide on the transaction's snapshot; the
    /// commit writes the record (journal entry, log line) and only then applies and answers. All
    /// before the lock is released. The decision cannot be kept or committed anywhere else.
    pub(crate) fn execute(&mut self, envelope: &Envelope) -> Result<Outcome, Unrecorded> {
        if self.fenced {
            tracing::error!(
                "store fenced: the journal may hold a request this process did not apply; restart to restore from it"
            );
            return Err(Unrecorded::Fenced);
        }
        let (journal, log) = (&mut self.journal, &mut self.log);
        let committed = self.ledger.transact(|tx| {
            let decision = tx.decide(envelope);
            tx.commit(decision, |record| write_ahead(journal, log, record))
        });
        match &committed {
            Ok(_) | Err(Unrecorded::Fenced) => {}
            Err(Unrecorded::Journal(e)) => {
                tracing::error!(error = %e, "journal entry not written; nothing changed");
                // The log still works: the request gets its line, saying that nothing happened.
                // (Replay reruns it with a failing record: nothing changes there either.)
                write(
                    &mut self.log,
                    Logged::Command {
                        input: CommandInput::of(envelope.key, &Claim::of(&envelope.request)),
                        outcome: CommandOutcome::NotPersisted,
                    },
                );
            }
            Err(Unrecorded::Log(e)) => {
                tracing::error!(error = %e, "request log line not written; journal entry taken back; nothing changed");
            }
            Err(Unrecorded::Stuck(e, cut)) => {
                self.fenced = true;
                tracing::error!(error = %e, take_back = %cut, "record failed and the journal could not be cut back; store fenced until a restart");
            }
        }
        committed
    }

    /// THE READ POINT – the core answers once the line is written; the line holds the IDs of
    /// the answer, not its content.
    ///
    /// # Errors
    /// The line could not be written: nothing is answered (503).
    pub(crate) fn ask(&mut self, q: &QueryEnvelope) -> io::Result<Result<View, QueryError>> {
        let log = &mut self.log;
        let answered = self.ledger.query(q, |answer| {
            log.write(&line(Logged::Query {
                input: QueryInput::of(q),
                outcome: QueryOutcome::of(answer),
            }))
        });
        if let Err(e) = &answered {
            tracing::error!(error = %e, "request log line not written; read not answered");
        }
        answered
    }

    /// A request refused at the border: its line names the route and the reason, nothing else.
    ///
    /// # Errors
    /// The line could not be written: the refusal is not answered either (503).
    pub(crate) fn refused(
        &mut self,
        route: &str,
        actor: Option<UserId>,
        reason: Reject,
    ) -> io::Result<()> {
        let written = self.log.write(&line(Logged::Refused {
            route: route.to_owned(),
            actor: actor.map(UserId::get),
            reason,
        }));
        if let Err(e) = &written {
            tracing::error!(error = %e, "request log line not written; refusal not answered");
        }
        written
    }

    /// The log written so far, for tests.
    #[cfg(test)]
    pub(crate) fn log_text(&self) -> String {
        match &self.log {
            Sink::Stdout => String::new(),
            Sink::Memory { bytes, .. } => String::from_utf8_lossy(bytes).into_owned(),
        }
    }

    /// For tests: from now on, every log write fails (`true`) or succeeds again (`false`).
    #[cfg(test)]
    pub(crate) fn break_log(&mut self, broken: bool) {
        if let Sink::Memory { broken: now, .. } = &mut self.log {
            *now = broken;
        }
    }

    /// For tests: from now on, taking a journal append back fails.
    #[cfg(test)]
    pub(crate) fn break_take_back(&mut self) {
        self.journal.take_back_fails = true;
    }
}

/// THE RECORD – what `Tx::commit` runs before it applies anything: the journal entry of a request
/// carried out now (appended and synced), then the request's log line. A log line that cannot
/// be written takes the entry back. Only `Ok` lets the request count.
fn write_ahead(journal: &mut Journal, log: &mut Sink, record: &Record) -> Result<(), Unrecorded> {
    let appended = record
        .entry()
        .map(|entry| journal.append(&entry))
        .transpose()?;
    let logged = log.write(&line(Logged::Command {
        input: CommandInput::of(record.key, &record.claim),
        outcome: CommandOutcome::recorded(&record.outcome),
    }));
    let Err(failed) = logged else {
        return Ok(());
    };
    match appended.map(|a| journal.take_back(a)).transpose() {
        Ok(_) => Err(Unrecorded::Log(failed)),
        Err(cut) => Err(Unrecorded::Stuck(failed, cut)),
    }
}

/// One line, with this build's sha and the wall clock.
fn line(record: Logged) -> Line {
    Line {
        git_sha: crate::GIT_SHA.to_owned(),
        logged_at_ms: wall_clock_ms(),
        record,
    }
}

/// Writes a line that nothing waits for (the `not_persisted` line of a request that was already
/// not carried out). If it cannot be written, that is reported on stderr.
fn write(log: &mut Sink, record: Logged) {
    if let Err(e) = log.write(&line(record)) {
        tracing::error!(error = %e, "request log line not written");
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
