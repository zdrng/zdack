//! Test helpers: an app whose request log is kept in memory, and request headers.

use crate::App;
use crate::journal::Journal;
use crate::log::Sink;
use crate::store::Store;
use axum::http::{HeaderMap, HeaderValue, header::AUTHORIZATION};
use domain::{Secret, UserId};
use server_core::{Ledger, Sessions};
use std::path::PathBuf;
use std::sync::Mutex;

pub(crate) const ALICE: &str = "alice-token";
pub(crate) const BOB: &str = "bob-token";

/// An app on `ledger` and `journal`, with alice (user 1) and bob (user 2), logging to memory.
pub(crate) fn app_with((ledger, journal): (Ledger, Journal)) -> App {
    let mut sessions = Sessions::default();
    sessions.insert(Secret::new(ALICE.to_owned()), UserId::from_raw(1));
    sessions.insert(Secret::new(BOB.to_owned()), UserId::from_raw(2));
    App {
        sessions,
        store: Mutex::new(Store::new(
            ledger,
            journal,
            Sink::Memory {
                bytes: Vec::new(),
                broken: false,
            },
        )),
    }
}

/// An app with an empty ledger and no journal.
pub(crate) fn memory_app() -> App {
    app_with((Ledger::default(), Journal::default()))
}

/// The request log the app wrote so far.
pub(crate) fn log_of(app: &App) -> String {
    app.store.lock().unwrap().log_text()
}

pub(crate) fn with_authorization(value: &[u8]) -> HeaderMap {
    let mut headers = HeaderMap::new();
    headers.insert(AUTHORIZATION, HeaderValue::from_bytes(value).unwrap());
    headers
}

/// Headers of a request: a bearer token (none for a guest) and an idempotency key (none: missing).
pub(crate) fn headers(token: Option<&str>, key: Option<u128>) -> HeaderMap {
    let mut headers = match token {
        Some(token) => with_authorization(format!("Bearer {token}").as_bytes()),
        None => HeaderMap::new(),
    };
    if let Some(key) = key {
        headers.insert(
            "idempotency-key",
            HeaderValue::from_str(&format!("{key:032x}")).unwrap(),
        );
    }
    headers
}

/// Headers of a logged-in user's request with a key.
pub(crate) fn request(token: &str, key: u128) -> HeaderMap {
    headers(Some(token), Some(key))
}

/// A fresh file path for one test.
pub(crate) fn journal_file(name: &str) -> PathBuf {
    let path =
        std::env::temp_dir().join(format!("zdack-journal-{name}-{}.jsonl", std::process::id()));
    let _ignored = std::fs::remove_file(&path);
    path
}
