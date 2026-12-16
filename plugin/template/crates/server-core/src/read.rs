//! Reads as a core function: every read goes through the core, like every write.
//!
//!   needs(query)        -> Load    "what must be fetched?"          (data, for the shell)
//!   answer(query, rows) -> View    "what may the reader see of it?" (every row checked again)
//!   query(state, query) -> View    the same over the in-memory state: answer(needs, load)
//!
//! A read produces no events and cannot change anything: it takes `&State` and returns a
//! `View` (shells call it as `Ledger::query`, with `&Ledger`). Its authority comes from the same capability as a write ([`Authenticated`]), and
//! every row passes the one visibility rule (`sees`) before it reaches a view, however it
//! was loaded. A shell that over-fetches cannot leak: the extra rows are dropped here.

use crate::auth::Authenticated;
use crate::model::State;
use alloc::vec::Vec;
use domain::{Title, TodoId, UserId};

/// What a reader can ask. Only logged-in users read: a [`QueryEnvelope`] needs an
/// [`Authenticated`], so "a guest reads nothing" is a property of the types.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Query {
    /// The reader's todos, each once, in ID order.
    MyTodos,
    /// One todo.
    Todo {
        /// Target.
        id: TodoId,
    },
}

/// A query plus the proof of who asks.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QueryEnvelope {
    /// Who reads. Only `Sessions::authenticate` makes one.
    pub reader: Authenticated,
    /// What is asked for.
    pub query: Query,
}

/// Why a query has no answer.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum QueryError {
    /// Does not exist OR belongs to someone else (deliberately indistinguishable).
    NotFound,
}

/// What a query needs from storage, as data. A database shell turns it into one `SELECT`;
/// the in-memory ledger answers it in [`crate::Ledger::query`]. Loading more than this is harmless (the core
/// drops what the reader may not see); loading less is not caught.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Load {
    /// Every todo owned by this user.
    TodosOwnedBy(UserId),
    /// The todo with this ID, whoever owns it.
    Todo(TodoId),
}

/// One stored todo as the shell loaded it. A row is a claim, not a permission: [`answer`]
/// checks every row against the reader before anything of it reaches a [`View`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Row {
    /// ID.
    pub id: TodoId,
    /// Owner, as stored.
    pub owner: UserId,
    /// Title, as stored.
    pub title: Title,
    /// Done?
    pub done: bool,
}

/// One todo as its reader sees it. Shells read the fields; only the core builds one, from a
/// `Sees` witness (`#[non_exhaustive]`: no struct expression outside this crate).
#[non_exhaustive]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TodoView {
    /// For `complete`/`delete`.
    pub id: TodoId,
    /// Title.
    pub title: Title,
    /// Done?
    pub done: bool,
}

/// The answer to a query.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum View {
    /// Answer to [`Query::MyTodos`].
    Todos(Vec<TodoView>),
    /// Answer to [`Query::Todo`].
    Todo(TodoView),
}

/// Witness: "the reader may see `row`". The read-side counterpart of `Owns`.
#[derive(Debug)]
struct Sees<'r> {
    row: &'r Row,
}

impl Sees<'_> {
    /// The only way to a [`TodoView`].
    fn view(&self) -> TodoView {
        TodoView {
            id: self.row.id,
            title: self.row.title.clone(),
            done: self.row.done,
        }
    }
}

/// THE visibility rule, the only way to obtain a [`Sees`]: a reader sees their own todos.
/// (Shared todos would change this function, and the spec's P7 with it.)
fn sees(reader: UserId, row: &Row) -> Option<Sees<'_>> {
    (row.owner == reader).then_some(Sees { row })
}

/// What `q` needs from storage. Pure.
#[must_use]
pub fn needs(q: &QueryEnvelope) -> Load {
    match q.query {
        Query::MyTodos => Load::TodosOwnedBy(q.reader.user()),
        Query::Todo { id } => Load::Todo(id),
    }
}

/// Every row the reader may see, as views, in load order: each row passes [`sees`], the rest
/// is dropped. Every read path goes through here, whoever loaded the rows.
pub(crate) fn visible(reader: UserId, rows: &[Row]) -> Vec<TodoView> {
    rows.iter()
        .filter_map(|row| sees(reader, row))
        .map(|w| w.view())
        .collect()
}

/// Answers `q` from rows the shell loaded for [`needs`]. Pure and total. Only rows that pass
/// the visibility rule reach the view, whoever loaded them; the list comes out in ID order
/// with each todo once, whatever order the rows came in.
///
/// # Errors
/// [`QueryError::NotFound`] when the asked-for todo is missing or foreign.
pub fn answer(q: &QueryEnvelope, rows: &[Row]) -> Result<View, QueryError> {
    let mut items = visible(q.reader.user(), rows);
    match q.query {
        Query::MyTodos => {
            items.sort_by_key(|v| v.id);
            items.dedup_by_key(|v| v.id);
            Ok(View::Todos(items))
        }
        Query::Todo { id } => items
            .into_iter()
            .find(|v| v.id == id)
            .map(View::Todo)
            .ok_or(QueryError::NotFound),
    }
}

/// The in-memory loader: what a `SELECT` for `load` would return.
fn load(s: &State, load: Load) -> Vec<Row> {
    let row = |(id, t): (&TodoId, &crate::model::Todo)| Row {
        id: *id,
        owner: t.owner,
        title: t.title.clone(),
        done: t.done,
    };
    match load {
        Load::TodosOwnedBy(user) => s
            .todos
            .iter()
            .filter(|(_, t)| t.owner == user)
            .map(row)
            .collect(),
        Load::Todo(id) => s.todos.get_key_value(&id).map(row).into_iter().collect(),
    }
}

/// Answers a query over the in-memory state: [`answer`] on what [`needs`] loads. Pure and
/// total. The only read path into a [`State`]; shells reach it as `Ledger::query`.
///
/// # Errors
/// [`QueryError::NotFound`] when the asked-for todo is missing or foreign.
pub(crate) fn query(s: &State, q: &QueryEnvelope) -> Result<View, QueryError> {
    answer(q, &load(s, needs(q)))
}
