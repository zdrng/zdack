//! Pattern: one ID type per entity.
//!
//! A `UserId` can never be passed where a `TodoId` is expected, even though both are `u32`.
//! IDs from outside are not "valid" or "invalid" by themselves; whether an ID refers to
//! something is decided by the core (lookup → `NotFound`).

macro_rules! typed_id {
    ($(#[$doc:meta])* $name:ident) => {
        $(#[$doc])*
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
        pub struct $name(u32);

        impl $name {
            /// Wraps a raw number. IDs carry no rules of their own.
            #[must_use]
            pub const fn from_raw(raw: u32) -> Self {
                Self(raw)
            }

            /// The raw number, for storage and transport.
            #[must_use]
            pub const fn get(self) -> u32 {
                self.0
            }
        }

        impl crate::untrusted::FromUntrusted<u32> for $name {
            type Error = core::convert::Infallible;

            fn from_untrusted(raw: u32) -> Result<Self, Self::Error> {
                Ok(Self(raw))
            }
        }
    };
}

typed_id!(
    /// Identity of a user.
    UserId
);

typed_id!(
    /// Identity of a todo. Assigned exclusively by the server core.
    TodoId
);
