//! Pattern: capability types. "Is logged in" is a value you must present, not a bool.

use alloc::collections::BTreeMap;
use alloc::string::String;
use domain::{Secret, UserId};

/// Proof that a user is logged in. Private field, no public constructor: outside the core only
/// [`Sessions::authenticate`] creates one (inside, `Ledger::restore` re-creates the one a
/// journal entry claims).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Authenticated {
    user: UserId,
}

impl Authenticated {
    /// The logged-in user.
    #[must_use]
    pub fn user(&self) -> UserId {
        self.user
    }

    /// For tests and proofs only: "assume user X is logged in …"
    #[cfg(any(test, kani))]
    pub(crate) fn assume(user: UserId) -> Self {
        Self { user }
    }

    /// The other source, crate-private: restoring a journal entry re-decides the request it
    /// claims, on behalf of the user it names. The journal is trusted for who asked (that is the
    /// storage's job); `Ledger::restore` checks that what is stored is what the core decides.
    pub(crate) const fn claimed(user: UserId) -> Self {
        Self { user }
    }
}

/// Who makes a request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Actor {
    /// Not logged in.
    Guest,
    /// Logged in, with proof.
    User(Authenticated),
}

/// Session token → user. Tokens are `Secret`s: they never show up in logs.
/// (Login itself, password hashing and constant-time comparison belong in the shell. The
/// shell turns a credential on the wire into an [`Actor`] in exactly one function, its
/// authentication point, which is unproven and tested.)
#[derive(Debug, Default)]
pub struct Sessions {
    tokens: BTreeMap<Secret<String>, UserId>,
}

impl Sessions {
    /// Registers a token for a user.
    pub fn insert(&mut self, token: Secret<String>, user: UserId) {
        self.tokens.insert(token, user);
    }

    /// Pure: token in, actor out. Unknown or missing → guest.
    #[must_use]
    pub fn authenticate(&self, bearer: Option<&Secret<String>>) -> Actor {
        match bearer.and_then(|t| self.tokens.get(t)) {
            Some(&user) => Actor::User(Authenticated { user }),
            None => Actor::Guest,
        }
    }
}
