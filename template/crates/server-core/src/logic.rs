//! The server as a state machine.
//!
//!   decide(state, envelope) -> events     "what should happen?"
//!   apply(state, event)     -> state      "how does the world change?"
//!
//! Both are pure and total, so properties are proven by induction:
//! holds initially + preserved by every step ⇒ always holds.
//!
//! Complete mediation for writes: an [`Event`] can only be made here, from a capability
//! (`Authenticated`) or a witness (`Owns`). Every variant is `#[non_exhaustive]`, so outside
//! this crate an event can be inspected but not constructed, and `State` changes only by
//! applying events `decide` returned.

use crate::auth::Authenticated;
use crate::model::{State, Todo};
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use core::marker::PhantomData;
use domain::{IdempotencyKey, Title, TodoId, UserId};

/// Everything a guest CAN express. There is no other variant.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GuestCmd {
    /// Leave a log message.
    Log {
        /// Content.
        message: String,
    },
}

/// Commands of logged-in users.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UserCmd {
    /// Create a todo.
    Create {
        /// Already parsed, therefore valid.
        title: Title,
    },
    /// Mark a todo as done.
    Complete {
        /// Target.
        id: TodoId,
    },
    /// Delete a todo.
    Delete {
        /// Target.
        id: TodoId,
    },
    /// Leave a log message.
    Log {
        /// Content.
        message: String,
    },
}

/// A user request requires an [`Authenticated`]:
/// "guests can only log" is a property of the type system.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Request {
    /// From a guest.
    Guest(GuestCmd),
    /// From a logged-in user.
    User(Authenticated, UserCmd),
}

/// A request plus its idempotency key. Retrying with the same key is safe.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Envelope {
    /// Chosen by the client, identical on every retry of the same intent.
    pub key: IdempotencyKey,
    /// What is asked for.
    pub request: Request,
}

/// What happened. The single source of truth.
///
/// Every variant is `#[non_exhaustive]`: shells match on events (with `..`) but cannot build
/// one. A new variant gets the attribute too, or a shell could forge it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    /// A todo was created.
    #[non_exhaustive]
    Created {
        /// New ID.
        id: TodoId,
        /// Owner.
        owner: UserId,
        /// Title.
        title: Title,
    },
    /// A todo was completed.
    #[non_exhaustive]
    Completed {
        /// Target.
        id: TodoId,
        /// By whom.
        by: UserId,
    },
    /// A todo was deleted.
    #[non_exhaustive]
    Deleted {
        /// Target.
        id: TodoId,
        /// By whom.
        by: UserId,
    },
    /// Log entry.
    #[non_exhaustive]
    Logged {
        /// Who (`None` = guest).
        actor: Option<UserId>,
        /// Content.
        message: String,
    },
    /// An accepted request's key. Later requests with this key are no-ops.
    #[non_exhaustive]
    KeyUsed {
        /// The key.
        key: IdempotencyKey,
    },
}

/// Why a request was rejected. A rejected request does not use up its key.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DecideError {
    /// Does not exist OR belongs to someone else (deliberately indistinguishable).
    NotFound,
    /// All IDs are taken.
    IdSpaceExhausted,
}

/// Witness: "`by` owns `id`", bound to exactly this state snapshot.
/// While it is alive the state is borrowed and cannot change.
#[derive(Debug)]
pub(crate) struct Owns<'s> {
    id: TodoId,
    by: UserId,
    todo: &'s Todo,
    _snapshot: PhantomData<&'s State>,
}

/// THE ownership rule, the only way to obtain an [`Owns`]: `found` is what the state holds
/// under `id`, and only its owner gets a proof. Missing and foreign look the same.
pub(crate) fn owns(
    user: UserId,
    id: TodoId,
    found: Option<&Todo>,
) -> Result<Owns<'_>, DecideError> {
    match found {
        Some(todo) if todo.owner == user => Ok(Owns {
            id,
            by: user,
            todo,
            _snapshot: PhantomData,
        }),
        Some(_) | None => Err(DecideError::NotFound),
    }
}

/// Looks `id` up in this snapshot and applies the ownership rule.
fn check_owner(s: &State, user: UserId, id: TodoId) -> Result<Owns<'_>, DecideError> {
    owns(user, id, s.todos.get(&id))
}

/// Completing requires a proof of ownership.
pub(crate) fn complete(proof: &Owns<'_>) -> Vec<Event> {
    if proof.todo.done {
        vec![] // already done: accepted, nothing changes
    } else {
        vec![Event::Completed {
            id: proof.id,
            by: proof.by,
        }]
    }
}

/// Deleting requires a proof of ownership.
pub(crate) fn delete(proof: &Owns<'_>) -> Vec<Event> {
    vec![Event::Deleted {
        id: proof.id,
        by: proof.by,
    }]
}

/// The ID the next create receives, or `None` when every ID is taken.
/// `u32::MAX` is never issued: no counter value would be left above it (I1).
pub(crate) fn issue_id(next_id: u32) -> Option<TodoId> {
    (next_id != u32::MAX).then_some(TodoId::from_raw(next_id))
}

/// The counter after `id` was created: above every issued ID and never lower than before.
pub(crate) fn advance(next_id: u32, id: TodoId) -> u32 {
    next_id.max(id.get().saturating_add(1))
}

/// Decides which events an envelope produces. Pure and total.
///
/// # Errors
/// [`DecideError::NotFound`] for foreign/unknown todos,
/// [`DecideError::IdSpaceExhausted`] when no ID is left.
pub fn decide(s: &State, envelope: &Envelope) -> Result<Vec<Event>, DecideError> {
    if s.is_key_used(envelope.key) {
        return Ok(vec![]); // a retry of something already done
    }
    let mut events = decide_request(s, &envelope.request)?;
    events.push(Event::KeyUsed { key: envelope.key });
    Ok(events)
}

fn decide_request(s: &State, request: &Request) -> Result<Vec<Event>, DecideError> {
    match request {
        Request::Guest(cmd) => Ok(decide_guest(cmd)),
        Request::User(auth, cmd) => decide_user(s, auth.user(), cmd),
    }
}

/// What a guest's command produces. It needs no state: a guest can only log (P1).
pub(crate) fn decide_guest(cmd: &GuestCmd) -> Vec<Event> {
    match cmd {
        GuestCmd::Log { message } => vec![Event::Logged {
            actor: None,
            message: message.clone(),
        }],
    }
}

fn decide_user(s: &State, user: UserId, cmd: &UserCmd) -> Result<Vec<Event>, DecideError> {
    match cmd {
        UserCmd::Create { title } => {
            let id = issue_id(s.next_id).ok_or(DecideError::IdSpaceExhausted)?;
            Ok(vec![Event::Created {
                id,
                owner: user,
                title: title.clone(),
            }])
        }
        UserCmd::Complete { id } => check_owner(s, user, *id).map(|p| complete(&p)),
        UserCmd::Delete { id } => check_owner(s, user, *id).map(|p| delete(&p)),
        UserCmd::Log { message } => Ok(vec![Event::Logged {
            actor: Some(user),
            message: message.clone(),
        }]),
    }
}

/// Applies an event. Total: every input yields a state, nothing can panic.
#[must_use]
pub fn apply(mut s: State, e: &Event) -> State {
    match e {
        Event::Created { id, owner, title } => {
            s.todos.insert(
                *id,
                Todo {
                    owner: *owner,
                    title: title.clone(),
                    done: false,
                },
            );
            s.next_id = advance(s.next_id, *id);
        }
        Event::Completed { id, .. } => {
            if let Some(t) = s.todos.get_mut(id) {
                t.done = true;
            }
        }
        Event::Deleted { id, .. } => {
            s.todos.remove(id);
            s.deleted.insert(*id);
        }
        Event::Logged { .. } => {}
        Event::KeyUsed { key } => {
            s.used_keys.insert(*key);
        }
    }
    s
}

/// Applies a sequence of events.
#[must_use]
pub fn apply_all(s: State, events: &[Event]) -> State {
    events.iter().fold(s, apply)
}
