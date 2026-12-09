//! Pattern: units in the type. Money is an integer number of cents, never a float.

/// An amount of money in cents.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Cents(u64);

impl Cents {
    /// Zero.
    pub const ZERO: Self = Self(0);

    /// Wraps a raw number of cents.
    #[must_use]
    pub const fn new(cents: u64) -> Self {
        Self(cents)
    }

    /// The raw number of cents.
    #[must_use]
    pub const fn get(self) -> u64 {
        self.0
    }

    /// Addition that makes an overflow visible instead of wrapping.
    #[must_use]
    pub fn checked_add(self, other: Self) -> Option<Self> {
        self.0.checked_add(other.0).map(Self)
    }

    /// Subtraction that refuses to go below zero.
    #[must_use]
    pub fn checked_sub(self, other: Self) -> Option<Self> {
        self.0.checked_sub(other.0).map(Self)
    }

    /// Price times quantity.
    #[must_use]
    pub fn checked_times(self, quantity: u32) -> Option<Self> {
        self.0.checked_mul(u64::from(quantity)).map(Self)
    }

    /// Sum of many amounts; `None` on overflow.
    #[must_use]
    pub fn sum(items: &[Self]) -> Option<Self> {
        items
            .iter()
            .try_fold(Self::ZERO, |acc, x| acc.checked_add(*x))
    }
}
