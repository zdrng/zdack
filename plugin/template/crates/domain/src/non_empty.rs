//! Pattern: `NonEmpty<T>` – a list that cannot be empty.
//!
//! "An order has at least one line" becomes a type, not a check someone might forget.

use alloc::vec::Vec;
use core::num::NonZeroUsize;

/// A list with at least one element.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct NonEmpty<T> {
    head: T,
    tail: Vec<T>,
}

impl<T> NonEmpty<T> {
    /// A list with exactly one element.
    #[must_use]
    pub const fn new(head: T) -> Self {
        Self {
            head,
            tail: Vec::new(),
        }
    }

    /// `None` for an empty vector.
    #[must_use]
    pub fn from_vec(items: Vec<T>) -> Option<Self> {
        let mut it = items.into_iter();
        let head = it.next()?;
        Some(Self {
            head,
            tail: it.collect(),
        })
    }

    /// Always exists.
    #[must_use]
    pub const fn first(&self) -> &T {
        &self.head
    }

    /// Never zero.
    #[must_use]
    pub fn len(&self) -> NonZeroUsize {
        NonZeroUsize::MIN.saturating_add(self.tail.len())
    }

    /// Appends an element.
    pub fn push(&mut self, item: T) {
        self.tail.push(item);
    }

    /// All elements in order.
    pub fn iter(&self) -> impl Iterator<Item = &T> {
        core::iter::once(&self.head).chain(self.tail.iter())
    }

    /// Back to a plain vector (which is then known to be non-empty).
    #[must_use]
    pub fn into_vec(self) -> Vec<T> {
        let mut v = Vec::with_capacity(self.tail.len().saturating_add(1));
        v.push(self.head);
        v.extend(self.tail);
        v
    }
}
