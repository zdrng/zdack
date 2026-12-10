//! The journal: every accepted request, appended as one JSON line before the ledger changes
//! (write-ahead), and restored at startup by `Ledger::restore`, which decides every entry again.
//! The file format and its durability are unproven and tested.
//!
//! Plain data on both sides: an `Entry` is a claim, and reading one back parses every value
//! through the border's parsers (`wire.rs`).

use crate::wire::{RawCmd, Reject, StoredEvent, claim, claim_text, key_text, parse_key};
use serde::{Deserialize, Serialize};
use server_core::{Entry, Ledger};
use std::fs::{File, OpenOptions};
use std::io::{self, BufRead, BufReader, Write};
use std::path::Path;

/// Where committed entries go: an append-only JSON-lines file, or nowhere.
#[derive(Debug, Default)]
pub(crate) struct Journal {
    file: Option<File>,
}

impl Journal {
    /// Appends one entry as one line and syncs it, before the ledger changes (write-ahead).
    pub(crate) fn append(&mut self, entry: &Entry) -> io::Result<()> {
        let Some(file) = &mut self.file else {
            return Ok(());
        };
        let mut line = serde_json::to_vec(&StoredEntry::from(entry))?;
        line.push(b'\n');
        file.write_all(&line)?;
        file.sync_data()
    }
}

/// Opens (or creates) a journal file and restores the ledger from it. A line that does not parse
/// or an entry the core does not decide again the same way stops the start: the file is not
/// what this core wrote.
pub(crate) fn open_journal(path: &Path) -> io::Result<(Ledger, Journal)> {
    let file = OpenOptions::new()
        .create(true)
        .read(true)
        .append(true)
        .open(path)?;
    let (ledger, _entries) = restore(BufReader::new(&file))?;
    Ok((ledger, Journal { file: Some(file) }))
}

/// Reads a journal (never writes it) and restores the ledger from it: the starting point of a
/// `replay --from <journal>`. Also returns the entries, for `--emit-test`.
pub(crate) fn restore(journal: impl BufRead) -> io::Result<(Ledger, Vec<Entry>)> {
    let entries = journal
        .lines()
        .enumerate()
        .map(|(n, line)| {
            let stored: StoredEntry = serde_json::from_str(&line?)?;
            stored.parse().map_err(|reject| {
                io::Error::other(format!(
                    "journal line {}: invalid ({})",
                    n.saturating_add(1),
                    reject.name()
                ))
            })
        })
        .collect::<io::Result<Vec<Entry>>>()?;
    let ledger = Ledger::restore(entries.clone()).map_err(|e| {
        io::Error::other(format!(
            "journal line {}: {:?}",
            e.entry.saturating_add(1),
            e.divergence
        ))
    })?;
    Ok((ledger, entries))
}

#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct StoredEntry {
    key: String,
    claim: StoredClaim,
    events: Vec<StoredEvent>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "by", rename_all = "snake_case")]
enum StoredClaim {
    Guest { command: RawCmd },
    User { user: u32, command: RawCmd },
}

impl From<&Entry> for StoredEntry {
    fn from(entry: &Entry) -> Self {
        let claim = match claim_text(&entry.claim) {
            (None, command) => StoredClaim::Guest { command },
            (Some(user), command) => StoredClaim::User { user, command },
        };
        Self {
            key: key_text(entry.key),
            claim,
            events: entry.events.iter().map(StoredEvent::from).collect(),
        }
    }
}

impl StoredEntry {
    /// The entry read back, every value through the border's parsers.
    pub(crate) fn parse(self) -> Result<Entry, Reject> {
        let claim = match self.claim {
            StoredClaim::Guest { command } => claim(None, command)?,
            StoredClaim::User { user, command } => claim(Some(user), command)?,
        };
        Ok(Entry {
            key: parse_key(self.key)?,
            claim,
            events: self
                .events
                .into_iter()
                .map(StoredEvent::parse)
                .collect::<Result<_, _>>()?,
        })
    }
}
