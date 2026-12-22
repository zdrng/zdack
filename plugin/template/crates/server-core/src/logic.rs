//! The server as a state machine.
//!
//!   decide(state, envelope) -> events     "what should happen?"
//!   apply(state, event)     -> state      "how does the world change?"
//!
//! Both are pure and total, so properties are proven by induction:
//! holds initially + preserved by every step ⇒ always holds.
//!
//! Both are crate-private. `decide` is read-only (it gets `&State`, never `&mut`), and `apply`
//! takes the state by value; the only caller that applies events to the live state is
//! `Tx::commit` in `ledger.rs`, the commit boundary.
//!
//! Complete mediation for writes: an [`Event`] can only be made here, from a capability
//! (`Authenticated`) or a witness (`Owns`). `Event` is a struct with a private field, so outside
//! this crate an event can be read (`kind`) but not made, whatever [`EventKind`] variants exist.

use crate::auth::Authenticated;
use crate::model::{KeyUse, State, Todo};
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use core::marker::PhantomData;
use domain::{IdempotencyKey, Title, TodoId, UserId};

/// Everything a guest CAN express. There is no other variant.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum GuestCmd {
    /// Leave a log message.
    Log {
        /// Content.
        message: String,
    },
}

/// Commands of logged-in users.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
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
    /// Mark a done todo as open again.
    Reopen {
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

impl Request {
    /// Who asks: the logged-in user, or `None` for a guest.
    #[must_use]
    pub fn actor(&self) -> Option<UserId> {
        match self {
            Self::Guest(_) => None,
            Self::User(auth, _) => Some(auth.user()),
        }
    }
}

/// A request as the journal stores it and as a used key remembers it: who asked and what,
/// without the proof of login. Anyone can write one down; only `Ledger::restore` and
/// `Ledger::rerun` turn it back into a request, and only the core decides what it comes to.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Claim {
    /// From a guest.
    Guest(GuestCmd),
    /// From the user it names.
    User(UserId, UserCmd),
}

impl Claim {
    /// What a request claims: its command and the user its proof names. This is what a shell
    /// logs and journals of a request, and what its key is recorded for; everything `decide`
    /// depends on is in it (F7).
    #[must_use]
    pub fn of(request: &Request) -> Self {
        match request {
            Request::Guest(cmd) => Self::Guest(cmd.clone()),
            Request::User(who, cmd) => Self::User(who.user(), cmd.clone()),
        }
    }

    /// Who asked: the user it names, or `None` for a guest.
    #[must_use]
    pub const fn actor(&self) -> Option<UserId> {
        match self {
            Self::Guest(_) => None,
            Self::User(user, _) => Some(*user),
        }
    }

    /// The request this claims, with the proof re-created for the user it names.
    pub(crate) fn request(&self) -> Request {
        match self {
            Self::Guest(cmd) => Request::Guest(cmd.clone()),
            Self::User(user, cmd) => Request::User(Authenticated::claimed(*user), cmd.clone()),
        }
    }
}

/// A request plus its idempotency key. Retrying with the same key is safe: the same request with
/// the same key is a retry, another request with it is refused ([`DecideError::KeyReused`]). The
/// key is the requester's own: the same key from another requester is another key.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Envelope {
    /// Chosen by the client, identical on every retry of the same intent.
    pub key: IdempotencyKey,
    /// What is asked for.
    pub request: Request,
}

/// What happened. The single source of truth.
///
/// Sealed by its private field: outside this crate an event can be read ([`Event::kind`]) but not
/// made, and the core makes one only in `decide`, from a capability or a witness. The seal is
/// structural: it covers every variant of [`EventKind`], including the ones added later, with no
/// attribute to remember per variant.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Event(EventKind);

impl Event {
    /// Seals what `decide` (or the spec's test doubles) decided. Crate-private on purpose.
    pub(crate) const fn new(kind: EventKind) -> Self {
        Self(kind)
    }

    /// What happened, as plain data.
    #[must_use]
    pub const fn kind(&self) -> &EventKind {
        &self.0
    }
}

/// What an event says, as plain data. Anyone can write one down (a shell parsing its journal
/// does), but only the core turns one into an [`Event`], and only an `Event` changes state.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum EventKind {
    /// A todo was created.
    Created {
        /// New ID.
        id: TodoId,
        /// Owner.
        owner: UserId,
        /// Title.
        title: Title,
    },
    /// A todo was completed.
    Completed {
        /// Target.
        id: TodoId,
        /// By whom.
        by: UserId,
    },
    /// A done todo was opened again.
    Reopened {
        /// Target.
        id: TodoId,
        /// By whom.
        by: UserId,
    },
    /// A todo was deleted.
    Deleted {
        /// Target.
        id: TodoId,
        /// By whom.
        by: UserId,
    },
    /// Log entry.
    Logged {
        /// Who (`None` = guest).
        actor: Option<UserId>,
        /// Content.
        message: String,
    },
    /// An accepted request's key, with the request it was used for and what that request was
    /// told. Whose key it is follows from the claim (another requester's key is another key).
    /// Later, the same request of the same requester with this key is a retry: it decides nothing
    /// and is told `told` again; another request with it is refused.
    KeyUsed {
        /// The key.
        key: IdempotencyKey,
        /// The request it was used for, and so whose key it is.
        claim: Claim,
        /// What the request was told: its other events, in order (none when it had nothing to do).
        told: Vec<EventKind>,
    },
}

/// What `decide` accepted a request as. `E` is how its events are held: sealed [`Event`]s in a
/// decision, plain [`EventKind`]s in a [`Record`](crate::ledger::Record).
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Accepted<E = Event> {
    /// Carried out now: the events to commit, the record of its key ([`EventKind::KeyUsed`]) last.
    Now(Vec<E>),
    /// A retry: its requester used its key for exactly this request before. Nothing is committed;
    /// it is told again what that request was told, whatever happened since.
    Retry(Vec<EventKind>),
}

impl Accepted {
    /// The events to commit: none for a retry.
    #[must_use]
    pub fn events(&self) -> &[Event] {
        match self {
            Self::Now(events) => events,
            Self::Retry(_) => &[],
        }
    }

    /// What the requester is told: the request's events without the record of its key, or, for
    /// a retry, what the request it repeats was told. A create is told its new todo either way.
    #[must_use]
    pub fn told(&self) -> Vec<EventKind> {
        match self {
            Self::Now(events) => events
                .iter()
                .map(Event::kind)
                .filter(|e| !matches!(e, EventKind::KeyUsed { .. }))
                .cloned()
                .collect(),
            Self::Retry(told) => told.clone(),
        }
    }

    /// The same, as plain data: what a record holds of it.
    #[must_use]
    pub fn kinds(&self) -> Accepted<EventKind> {
        match self {
            Self::Now(events) => Accepted::Now(events.iter().map(|e| e.kind().clone()).collect()),
            Self::Retry(told) => Accepted::Retry(told.clone()),
        }
    }
}

/// The result of `decide`: what the request was accepted as, or why it was rejected.
pub type Outcome = Result<Accepted, DecideError>;

/// Why a request was rejected. A rejected request does not use up its key.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum DecideError {
    /// Does not exist OR belongs to someone else (deliberately indistinguishable).
    NotFound,
    /// All IDs are taken.
    IdSpaceExhausted,
    /// The requester already used this key for a different request. (Only their own requests
    /// count: another requester's use of the same key is another key.)
    KeyReused,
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
        vec![Event::new(EventKind::Completed {
            id: proof.id,
            by: proof.by,
        })]
    }
}

/// Reopening requires a proof of ownership. The mirror of [`complete`].
pub(crate) fn reopen(proof: &Owns<'_>) -> Vec<Event> {
    if proof.todo.done {
        vec![Event::new(EventKind::Reopened {
            id: proof.id,
            by: proof.by,
        })]
    } else {
        vec![] // already open: accepted, nothing changes
    }
}

/// Deleting requires a proof of ownership.
pub(crate) fn delete(proof: &Owns<'_>) -> Vec<Event> {
    vec![Event::new(EventKind::Deleted {
        id: proof.id,
        by: proof.by,
    })]
}

/// The ID the next create receives, or `None` when every ID is taken.
/// `u32::MAX` is never issued: no counter value would be left above it (I1).
///
/// The contract (`kani::ensures`) says all there is to say about the result; `proofs.rs` has Kani
/// check it for every input.
#[cfg_attr(kani, kani::ensures(|out: &Option<TodoId>| match out {
    Some(id) => id.get() == next_id && next_id != u32::MAX,
    None => next_id == u32::MAX,
}))]
pub(crate) fn issue_id(next_id: u32) -> Option<TodoId> {
    (next_id != u32::MAX).then_some(TodoId::from_raw(next_id))
}

/// The counter after `id` was created: above every issued ID and never lower than before.
///
/// "Above every issued ID" alone would allow `u32::MAX`, which burns every ID at the first create:
/// the contract's last line leaves exactly one result.
#[cfg_attr(kani, kani::requires(id.get() != u32::MAX))]
#[cfg_attr(kani, kani::ensures(|after: &u32| *after > id.get()
    && *after >= next_id
    && (*after == next_id || *after == id.get() + 1)))]
pub(crate) fn advance(next_id: u32, id: TodoId) -> u32 {
    next_id.max(id.get().saturating_add(1))
}

/// The todo after it was completed: done, with the same owner and title. What `apply` does to
/// the one todo a completion names (U2: a completion changes only that todo's status).
pub(crate) fn completed(todo: &Todo) -> Todo {
    Todo {
        done: true,
        ..todo.clone()
    }
}

/// The todo after it was reopened: open, with the same owner and title. What `apply` does to the
/// one todo a reopen names (U6: a reopen changes only that todo's status).
pub(crate) fn reopened(todo: &Todo) -> Todo {
    Todo {
        done: false,
        ..todo.clone()
    }
}

/// What a request's key says before anything else is decided: `None` for a key its requester has
/// not used, `Some(Ok(told))` for a retry (the same request again: nothing more to do, and it is
/// told `told`, what the first one was told), and `Some(Err(KeyReused))` for a key its requester
/// used for a different request. `first` is the key's record, if it was used.
pub(crate) fn key_check(
    first: Option<&KeyUse>,
    claim: &Claim,
) -> Option<Result<Vec<EventKind>, DecideError>> {
    first.map(|earlier| {
        if earlier.claim == *claim {
            Ok(earlier.told.clone())
        } else {
            Err(DecideError::KeyReused)
        }
    })
}

/// Decides what an envelope comes to. Pure, total and read-only: it sees `&State`.
/// Shells reach it only through `Tx::decide`, on the snapshot of their transaction.
///
/// # Errors
/// [`DecideError::NotFound`] for foreign/unknown todos,
/// [`DecideError::IdSpaceExhausted`] when no ID is left,
/// [`DecideError::KeyReused`] when the requester used the key for a different request.
pub(crate) fn decide(s: &State, envelope: &Envelope) -> Outcome {
    let claim = Claim::of(&envelope.request);
    let first = s.key_use(claim.actor(), envelope.key);
    if let Some(retry) = key_check(first, &claim) {
        // A retry decides nothing and is told what the first one was; another request is refused.
        return retry.map(Accepted::Retry);
    }
    let mut events = decide_request(s, &envelope.request)?;
    let told = events.iter().map(|e| e.kind().clone()).collect();
    events.push(Event::new(EventKind::KeyUsed {
        key: envelope.key,
        claim,
        told,
    }));
    Ok(Accepted::Now(events))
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
        GuestCmd::Log { message } => vec![Event::new(EventKind::Logged {
            actor: None,
            message: message.clone(),
        })],
    }
}

fn decide_user(s: &State, user: UserId, cmd: &UserCmd) -> Result<Vec<Event>, DecideError> {
    match cmd {
        UserCmd::Create { title } => {
            let id = issue_id(s.next_id).ok_or(DecideError::IdSpaceExhausted)?;
            Ok(vec![Event::new(EventKind::Created {
                id,
                owner: user,
                title: title.clone(),
            })])
        }
        UserCmd::Complete { id } => check_owner(s, user, *id).map(|p| complete(&p)),
        UserCmd::Reopen { id } => check_owner(s, user, *id).map(|p| reopen(&p)),
        UserCmd::Delete { id } => check_owner(s, user, *id).map(|p| delete(&p)),
        UserCmd::Log { message } => Ok(vec![Event::new(EventKind::Logged {
            actor: Some(user),
            message: message.clone(),
        })]),
    }
}

/// Applies an event, by value. Total: every input yields a state, nothing can panic.
/// Crate-private: outside the core, state changes only through `Tx::commit`.
#[must_use]
pub(crate) fn apply(mut s: State, e: &Event) -> State {
    match e.kind() {
        EventKind::Created { id, owner, title } => {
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
        EventKind::Completed { id, .. } => {
            if let Some(t) = s.todos.get_mut(id) {
                *t = completed(t);
            }
        }
        EventKind::Reopened { id, .. } => {
            if let Some(t) = s.todos.get_mut(id) {
                *t = reopened(t);
            }
        }
        EventKind::Deleted { id, .. } => {
            s.todos.remove(id);
            s.deleted.insert(*id);
        }
        EventKind::Logged { .. } => {}
        EventKind::KeyUsed { key, claim, told } => {
            s.used_keys.insert(
                (claim.actor(), *key),
                KeyUse {
                    claim: claim.clone(),
                    told: told.clone(),
                },
            );
        }
    }
    s
}

/// Applies a sequence of events, by value.
#[must_use]
pub(crate) fn apply_all(s: State, events: &[Event]) -> State {
    events.iter().fold(s, apply)
}
