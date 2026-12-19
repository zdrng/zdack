//! The server's state. It only ever arises from `State::default()` plus applied events.
//!
//! Complete mediation: outside this crate `State` is opaque. Its fields are private, it has
//! no public getters, and its `Debug` prints nothing of its content. The live state sits inside
//! a `Ledger`: writes go through `Ledger::transact`, reads through `Ledger::query`.

use crate::logic::{Claim, EventKind};
use alloc::collections::{BTreeMap, BTreeSet};
use alloc::vec::Vec;
use domain::{IdempotencyKey, Title, TodoId, UserId};

/// A todo entry. Crate-private: shells see todos only as `TodoView`s, built by `query`.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(crate) struct Todo {
    /// Who owns the todo.
    pub(crate) owner: UserId,
    /// The title.
    pub(crate) title: Title,
    /// Done?
    pub(crate) done: bool,
}

/// What a used key is recorded with: the request it was used for, and what that request was
/// told (its events, without the key's own record). A retry is told `told` again.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(crate) struct KeyUse {
    /// The request.
    pub(crate) claim: Claim,
    /// What it was told.
    pub(crate) told: Vec<EventKind>,
}

/// The entire server state. Fields are crate-private: the shell cannot build an
/// inconsistent state, cannot change it except by committing a decision, and cannot read it
/// except through `query`.
#[derive(Clone, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[cfg_attr(test, derive(Debug))]
pub struct State {
    pub(crate) todos: BTreeMap<TodoId, Todo>,
    pub(crate) deleted: BTreeSet<TodoId>,
    /// Used idempotency keys, each with whose it is (`None` = the guests), the request it was
    /// used for and what that request was told. A key belongs to its requester: another
    /// requester's use of the same key is a different key.
    pub(crate) used_keys: BTreeMap<(Option<UserId>, IdempotencyKey), KeyUse>,
    pub(crate) next_id: u32,
}

/// Outside the core's own tests, `Debug` is redacted: a debug string is a read path too.
/// (The model checker's counterexamples use the full, derived `Debug`.)
#[cfg(not(test))]
impl core::fmt::Debug for State {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("State").finish_non_exhaustive()
    }
}

impl State {
    /// Read access to a single todo, for the core's own checks.
    #[must_use]
    pub(crate) fn todo(&self, id: TodoId) -> Option<&Todo> {
        self.todos.get(&id)
    }

    /// The record of the request of `actor` that was accepted with this key, if one was. Keys
    /// are per requester, so one requester's keys never decide anything about another's requests.
    #[must_use]
    pub(crate) fn key_use(&self, actor: Option<UserId>, key: IdempotencyKey) -> Option<&KeyUse> {
        self.used_keys.get(&(actor, key))
    }

    /// Whether a request of `actor` with this key has already been accepted.
    #[must_use]
    pub(crate) fn is_key_used(&self, actor: Option<UserId>, key: IdempotencyKey) -> bool {
        self.key_use(actor, key).is_some()
    }
}
