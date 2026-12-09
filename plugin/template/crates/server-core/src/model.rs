//! The server's state. It only ever arises from `State::default()` plus applied events.

use alloc::collections::{BTreeMap, BTreeSet};
use domain::{IdempotencyKey, Title, TodoId, UserId};

/// A todo entry.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Todo {
    /// Who owns the todo.
    pub owner: UserId,
    /// The title.
    pub title: Title,
    /// Done?
    pub done: bool,
}

/// The entire server state. Fields are crate-private: the shell cannot build
/// an inconsistent state, it can only replay events.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct State {
    pub(crate) todos: BTreeMap<TodoId, Todo>,
    pub(crate) deleted: BTreeSet<TodoId>,
    pub(crate) used_keys: BTreeSet<IdempotencyKey>,
    pub(crate) next_id: u32,
}

impl State {
    /// Read access to a single todo.
    #[must_use]
    pub fn todo(&self, id: TodoId) -> Option<&Todo> {
        self.todos.get(&id)
    }

    /// Whether a request with this key has already been accepted.
    #[must_use]
    pub fn is_key_used(&self, key: IdempotencyKey) -> bool {
        self.used_keys.contains(&key)
    }
}
