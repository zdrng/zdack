//! Pattern: newtype + smart constructor ("parse, don't validate").

use crate::untrusted::FromUntrusted;
use alloc::string::{String, ToString};

/// A todo title that is guaranteed to be valid: trimmed, 1 to [`Title::MAX_CHARS`] characters.
/// The field is private: the only way to obtain a `Title` is parsing [`crate::Untrusted`] input.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Title(String);

/// Why a title was rejected.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TitleError {
    /// Empty or whitespace only.
    Empty,
    /// Longer than [`Title::MAX_CHARS`].
    TooLong,
}

impl Title {
    /// Maximum length in Unicode characters.
    pub const MAX_CHARS: usize = 200;

    /// The title as text.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl FromUntrusted<String> for Title {
    type Error = TitleError;

    fn from_untrusted(raw: String) -> Result<Self, Self::Error> {
        let t = raw.trim();
        if t.is_empty() {
            return Err(TitleError::Empty);
        }
        if t.chars().count() > Self::MAX_CHARS {
            return Err(TitleError::TooLong);
        }
        Ok(Title(t.to_string()))
    }
}
