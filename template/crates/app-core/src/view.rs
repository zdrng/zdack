//! `view(&Model) -> ViewModel`: everything a shell needs to draw, nothing it could misuse.

use crate::model::{ApiFailure, Model, Pending, Remote};
use crate::update::issue_request;
use alloc::string::String;
use alloc::vec::Vec;
use domain::{Title, TitleError, TodoId, Untrusted};

/// One row in the list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ItemView {
    /// For `CompletePressed` and `ReopenPressed`.
    pub id: TodoId,
    /// Display text.
    pub title: String,
    /// Checked? Ticking an open todo completes it, unticking a done one reopens it.
    pub done: bool,
    /// A completion or reopen of this todo is in flight (show a spinner, disable the checkbox).
    pub changing: bool,
}

/// The whole screen as plain data.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ViewModel {
    /// Rows, in ID order.
    pub items: Vec<ItemView>,
    /// Show a full-screen spinner (nothing loaded yet).
    pub loading: bool,
    /// The input field's text.
    pub draft: String,
    /// Inline error under the input field.
    pub draft_error: Option<TitleError>,
    /// Whether the "add" button is enabled. True exactly when pressing it would do something.
    pub can_submit: bool,
    /// Error banner for the last failed call.
    pub banner: Option<ApiFailure>,
}

/// Renders the model.
#[must_use]
pub fn view(m: &Model) -> ViewModel {
    let parsed: Result<Title, TitleError> = Untrusted::new(m.draft.as_str().into()).parse();
    let items = match &m.todos {
        Remote::Loaded(items) => items
            .iter()
            .map(|t| ItemView {
                id: t.id,
                title: t.title.as_str().into(),
                done: t.done,
                changing: m.is_changing(t.id),
            })
            .collect(),
        Remote::NotAsked | Remote::Loading | Remote::Failed(_) => Vec::new(),
    };
    ViewModel {
        items,
        loading: matches!(m.todos, Remote::Loading),
        draft: m.draft.as_str().into(),
        draft_error: if m.show_draft_error {
            parsed.as_ref().err().copied()
        } else {
            None
        },
        can_submit: parsed.is_ok()
            && !m.is_pending(Pending::Create)
            && issue_request(m.next_request).is_some(),
        banner: m.banner,
    }
}
