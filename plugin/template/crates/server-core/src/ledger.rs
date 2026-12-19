//! The commit boundary: the only place where the server's state changes.
//!
//! ```text
//! ledger.transact(|tx| {                 exclusive: `tx` is the only holder of `&mut Ledger`
//!     let decision = tx.decide(&env);    read-only: `decide` sees `&State`, nothing else
//!     tx.commit(decision, record)        consumes both: record, then apply, then answer
//! })
//! ```
//!
//! Atomic by construction:
//! - **Exclusivity lives only here.** [`Ledger::transact`] needs `&mut Ledger`, so a shell that
//!   shares the ledger between requests must hold a lock (or a single owner) to call it; the
//!   compiler rejects shared mutation without one. Inside, [`Tx`] holds the `&mut` and lends
//!   `decide` only `&State`.
//! - **A decision is bound to its snapshot.** [`Tx::decide`] returns a [`Decision<'tx>`]
//!   branded with the transaction's lifetime. The brand is invariant and the closure passed to
//!   `transact` is generic over it (`for<'tx>`), so every transaction has its own brand: a
//!   decision cannot be committed by another transaction, cannot leave its closure, and cannot
//!   outlive the commit that consumes it (trybuild cases in `tests/ui`). Between a decision and
//!   its commit, no other commit can happen.
//! - **Nothing counts before it is recorded (write-ahead).** A [`Decision`] is only data: its
//!   outcome is private. [`Tx::commit`] hands the decision's [`Record`] (the request, what it
//!   came to and, for a request carried out now, its journal [`Entry`]) to the shell's `record`
//!   first, for every decided request. Only when that succeeded are the events applied and is
//!   the outcome returned, so a shell can neither apply nor answer a request whose record failed
//!   (trybuild case `unrecorded_answer`). `apply` is crate-private; [`Ledger`] has private
//!   fields and no `Clone`.
//! - **A read is answered only once it is recorded.** [`Ledger::query`] hands the answer to the
//!   shell's `record` and returns it only when that succeeded.
//!
//! The journal of [`Entry`]s is the audit log and the truth; the state is derived from it.
//! [`Ledger::restore`] rebuilds a ledger from a stored journal by deciding every entry's claim
//! again and accepting it only if the core decides exactly the stored events (see
//! `references/operations.md`, section 5, for the trust boundary).
//!
//! The request log (every request that reached the core, accepted or not, with its outcome: one
//! [`Record`] each) is replayed through a [`Rerun`]: a ledger given up by value, on which every
//! logged request is decided and committed again as its [`Claim`], through the same
//! `transact`/`decide`/`commit` as in production. Nothing turns a `Rerun` back into a `Ledger`
//! (trybuild case `rerun_serves`), so a claim taken from a log never changes a ledger that serves
//! requests.

use crate::auth::Authenticated;
use crate::logic::{
    Accepted, Claim, DecideError, Envelope, Event, EventKind, Outcome, apply_all, decide,
};
use crate::model::State;
use crate::read::{Query, QueryEnvelope, QueryError, View, query};
use alloc::vec::Vec;
use core::convert::Infallible;
use core::marker::PhantomData;
use domain::{IdempotencyKey, UserId};

/// An invariant lifetime brand: `Decision<'a>` is `Decision<'b>` only when `'a` is `'b`, and no
/// coercion turns one into the other (a plain covariant lifetime could be shortened to match).
type Brand<'tx> = PhantomData<fn(&'tx ()) -> &'tx ()>;

/// The server's state behind its commit boundary. Core-owned: no public field, no `Clone`, a
/// redacted `Debug` (its `State`'s). A shell holds one (in a `Mutex` when requests run
/// concurrently) and can only read it through [`Ledger::query`] and change it through
/// [`Ledger::transact`].
#[derive(Debug, Default)]
#[cfg_attr(test, derive(Clone, PartialEq, Eq, PartialOrd, Ord))]
pub struct Ledger {
    pub(crate) state: State,
}

/// An open transaction: the only holder of `&mut Ledger`, for the duration of one closure.
#[derive(Debug)]
pub struct Tx<'tx> {
    ledger: &'tx mut Ledger,
    brand: Brand<'tx>,
}

/// What `decide` returned on one transaction's snapshot. Only that transaction can commit it.
#[derive(Debug)]
#[must_use = "a decision changes nothing until its transaction commits it"]
pub struct Decision<'tx> {
    envelope: Envelope,
    outcome: Outcome,
    brand: Brand<'tx>,
}

/// One accepted request as it is persisted: the unit of the audit log. A [`Record`] holds one
/// for each request carried out now (rejections and retries change nothing and are not
/// journaled); a shell writes it and, on startup, reads it back for [`Ledger::restore`].
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Entry {
    /// The request's idempotency key.
    pub key: IdempotencyKey,
    /// Who asked for what.
    pub claim: Claim,
    /// The events the core decided, in order.
    pub events: Vec<EventKind>,
}

/// What is recorded of one decided request before any of it counts (write-ahead): who asked
/// for what, with which key, and what the core decided, as plain data. [`Tx::commit`] hands one
/// to the shell's `record` for every decided request, accepted or not; the shell writes it as
/// the request's log line and, for a request carried out now, its journal [`Entry`]
/// ([`Record::entry`]), and only then does the request count: its events are applied and its
/// outcome is returned.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Record {
    /// The request's idempotency key.
    pub key: IdempotencyKey,
    /// Who asked for what.
    pub claim: Claim,
    /// What the core decided: the events of a request carried out now, what a retry is told
    /// again, or why the request was refused.
    pub outcome: Result<Accepted<EventKind>, DecideError>,
}

impl Record {
    /// The record of `envelope`, decided as `outcome`.
    #[must_use]
    pub fn of(envelope: &Envelope, outcome: &Outcome) -> Self {
        Self {
            key: envelope.key,
            claim: Claim::of(&envelope.request),
            outcome: outcome.as_ref().map(Accepted::kinds).map_err(|e| *e),
        }
    }

    /// Its journal entry: for a request carried out now, its key, claim and events; `None` for a
    /// retry or a refusal, which change nothing.
    #[must_use]
    pub fn entry(&self) -> Option<Entry> {
        match &self.outcome {
            Ok(Accepted::Now(events)) => Some(Entry {
                key: self.key,
                claim: self.claim.clone(),
                events: events.clone(),
            }),
            Ok(Accepted::Retry(_)) | Err(_) => None,
        }
    }
}

/// A ledger given up to rerun a request log (`references/operations.md`, section 6): every
/// logged request is decided and committed again as its [`Claim`], through
/// [`Ledger::transact`], [`Tx::decide`] and [`Tx::commit`], exactly as in production.
///
/// Made only by [`Ledger::rerun`], which takes the ledger by value (`Ledger` has no `Clone`),
/// and never turned back into a `Ledger`: who asked, as a log claims it, changes only a ledger
/// that no longer serves requests. (Like a journal, a log is trusted for who asked; a rerun
/// shows what the core decides for those claims, it does not authenticate them.)
#[derive(Debug)]
pub struct Rerun {
    pub(crate) ledger: Ledger,
}

/// Why a stored journal does not restore.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RestoreError {
    /// The position of the first entry that does not replay (0-based).
    pub entry: usize,
    /// How it differs from what the core decides.
    pub divergence: Divergence,
}

/// How a stored entry differs from what the core decides for its claim on the restored state.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Divergence {
    /// The core rejects the claimed request here.
    Rejected(DecideError),
    /// The key is already used here: an entry is never a retry.
    Retry,
    /// The core decides other events than the entry stores.
    OtherEvents,
}

impl Ledger {
    /// Opens a transaction for `work`. Exclusive: it needs `&mut self`. `work` is generic over
    /// the transaction's brand, so a [`Decision`] made inside cannot be returned or kept, and
    /// one made in another transaction cannot be committed here. Not committing changes nothing.
    pub fn transact<R>(&mut self, work: impl for<'tx> FnOnce(Tx<'tx>) -> R) -> R {
        work(Tx {
            ledger: self,
            brand: PhantomData,
        })
    }

    /// Answers a query on the current state: the in-memory read path (`query` in `read.rs`). The
    /// answer is handed to `record` first (the shell writes the read's log line) and returned
    /// only when that succeeded: a read is answered only once it is recorded.
    ///
    /// # Errors
    /// What `record` returned; then nothing is answered. Inside, [`QueryError::NotFound`] when
    /// the asked-for todo is missing or foreign.
    pub fn query<E>(
        &self,
        q: &QueryEnvelope,
        record: impl FnOnce(&Result<View, QueryError>) -> Result<(), E>,
    ) -> Result<Result<View, QueryError>, E> {
        let answer = query(&self.state, q);
        record(&answer)?;
        Ok(answer)
    }

    /// Rebuilds a ledger from a stored journal, oldest entry first. Every entry is decided again
    /// on the state restored so far, as the request it claims, and accepted only if the core
    /// decides exactly the stored events. So a restored ledger is a state the core can reach,
    /// whatever the storage holds. (Whether the storage's claims of who asked are authentic is
    /// the storage's job: see `references/operations.md`, section 5.)
    ///
    /// # Errors
    /// The first entry that does not replay, and how.
    pub fn restore<I: IntoIterator<Item = Entry>>(journal: I) -> Result<Self, RestoreError> {
        journal
            .into_iter()
            .enumerate()
            .try_fold(State::default(), |s, (entry, e)| {
                replay(s, &e).map_err(|divergence| RestoreError { entry, divergence })
            })
            .map(|state| Self { state })
    }

    /// Gives this ledger up for rerunning a request log, starting from its state: the empty
    /// ledger for a log that starts with the first request, a restored journal for a log that
    /// starts where that journal ended. By value, and there is no way back.
    #[must_use]
    pub fn rerun(self) -> Rerun {
        Rerun { ledger: self }
    }
}

impl Rerun {
    /// Reruns one logged request: the request `claim` names, with idempotency key `key`,
    /// decided and committed in one transaction, as in production. `record` stands in for the
    /// writes of its record: `Ok` for a request whose record was written, `Err` for one the log
    /// records as not persisted (then, as in production, nothing changes).
    ///
    /// # Errors
    /// What `record` returned; then nothing changed.
    pub fn command<E>(
        &mut self,
        key: IdempotencyKey,
        claim: &Claim,
        record: impl FnOnce(&Record) -> Result<(), E>,
    ) -> Result<Outcome, E> {
        let envelope = Envelope {
            key,
            request: claim.request(),
        };
        self.ledger.transact(|tx| {
            let decision = tx.decide(&envelope);
            tx.commit(decision, record)
        })
    }

    /// Reruns one logged read, as the reader the log names, through [`Ledger::query`]. Nothing
    /// is recorded: the log being rerun is the record.
    ///
    /// # Errors
    /// [`QueryError::NotFound`] when the asked-for todo is missing or foreign.
    pub fn query(&self, reader: UserId, query: Query) -> Result<View, QueryError> {
        let q = QueryEnvelope {
            reader: Authenticated::claimed(reader),
            query,
        };
        match self.ledger.query(&q, |_| Ok::<(), Infallible>(())) {
            Ok(answer) => answer,
            Err(never) => match never {},
        }
    }
}

impl<'tx> Tx<'tx> {
    /// Decides `envelope` on this transaction's snapshot. Read-only: `decide` gets `&State`.
    pub fn decide(&self, envelope: &Envelope) -> Decision<'tx> {
        Decision {
            envelope: envelope.clone(),
            outcome: decide(&self.ledger.state, envelope),
            brand: PhantomData,
        }
    }

    /// Commits a decision of this transaction, consuming both, in the write-ahead order: its
    /// [`Record`] is handed to `record` first, for every decided request (a refusal and a retry
    /// too: their log line is part of the record). Only when `record` succeeded are the events of
    /// a request carried out now applied, and only then is the outcome returned. A retry or a
    /// refusal changes nothing.
    ///
    /// # Errors
    /// What `record` returned; then nothing changed and nothing is answered.
    pub fn commit<E>(
        self,
        decision: Decision<'tx>,
        record: impl FnOnce(&Record) -> Result<(), E>,
    ) -> Result<Outcome, E> {
        let Decision {
            envelope, outcome, ..
        } = decision;
        record(&Record::of(&envelope, &outcome))?;
        if let Ok(accepted) = &outcome {
            let before = core::mem::take(&mut self.ledger.state);
            self.ledger.state = apply_all(before, accepted.events());
        }
        Ok(outcome)
    }
}

impl Entry {
    /// The envelope this entry claims.
    pub(crate) fn envelope(&self) -> Envelope {
        Envelope {
            key: self.key,
            request: self.claim.request(),
        }
    }
}

/// Restores one entry onto `s`: the claim is decided again, and the entry is accepted only if
/// that is exactly the stored events. By value, like `apply`. (The spec's `Replay`.)
///
/// # Errors
/// How the entry diverges from the core's decision.
pub(crate) fn replay(s: State, entry: &Entry) -> Result<State, Divergence> {
    match decide(&s, &entry.envelope()) {
        Err(e) => Err(Divergence::Rejected(e)),
        Ok(Accepted::Retry(_)) => Err(Divergence::Retry),
        Ok(Accepted::Now(events)) if events.iter().map(Event::kind).eq(entry.events.iter()) => {
            Ok(apply_all(s, &events))
        }
        Ok(Accepted::Now(_)) => Err(Divergence::OtherEvents),
    }
}
