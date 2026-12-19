//! The journal: every request carried out, appended as one JSON line (and synced) before the
//! ledger changes and before its log line (write-ahead, `store.rs`), and restored at startup by
//! `Ledger::restore`, which decides every entry again. An append that fails leaves nothing of
//! itself behind, and an append can be taken back when the log line after it fails, so the
//! journal never holds a request the ledger did not apply. The file format and its durability
//! are unproven and tested.
//!
//! Plain data on both sides: an `Entry` is a claim, and reading one back parses every value
//! through the border's parsers (`wire.rs`).

use crate::store::Unrecorded;
use crate::wire::{Reject, StoredClaim, StoredEvent, key_text, parse_key};
use serde::{Deserialize, Serialize};
use server_core::{Entry, Ledger};
use std::fs::{File, OpenOptions};
use std::io::{self, BufRead, BufReader, Write};
use std::path::Path;

/// Where committed entries go: an append-only JSON-lines file, or nowhere.
#[derive(Debug, Default)]
pub(crate) struct Journal {
    file: Option<File>,
    /// For tests: taking an append back fails, as a dying disk's would.
    #[cfg(test)]
    pub(crate) take_back_fails: bool,
}

/// Where an append began: what [`Journal::take_back`] cuts the file back to.
#[derive(Clone, Copy, Debug)]
#[must_use = "an append is taken back if the record's log line fails"]
pub(crate) struct Appended {
    start: u64,
}

impl Journal {
    /// A journal on `file`.
    pub(crate) const fn on(file: File) -> Self {
        Self {
            file: Some(file),
            #[cfg(test)]
            take_back_fails: false,
        }
    }

    /// Appends one entry as one line and syncs it, before the ledger changes (write-ahead). If
    /// that fails, whatever of the line reached the file is cut off again: a failed append
    /// leaves the journal as it was (`Unrecorded::Journal`). If even that fails, the journal's
    /// end is unknown (`Unrecorded::Stuck`).
    pub(crate) fn append(&mut self, entry: &Entry) -> Result<Appended, Unrecorded> {
        let Some(file) = &mut self.file else {
            return Ok(Appended { start: 0 });
        };
        let mut line = serde_json::to_vec(&StoredEntry::from(entry))
            .map_err(|e| Unrecorded::Journal(e.into()))?;
        line.push(b'\n');
        let start = file.metadata().map_err(Unrecorded::Journal)?.len();
        let Err(failed) = file.write_all(&line).and_then(|()| file.sync_data()) else {
            return Ok(Appended { start });
        };
        let unchanged = file.metadata().is_ok_and(|now| now.len() == start);
        if unchanged {
            return Err(Unrecorded::Journal(failed));
        }
        match file.set_len(start).and_then(|()| file.sync_data()) {
            Ok(()) => Err(Unrecorded::Journal(failed)),
            Err(cut) => Err(Unrecorded::Stuck(failed, cut)),
        }
    }

    /// Takes the last append back: the file ends where it ended before it (and is synced).
    pub(crate) fn take_back(&mut self, appended: Appended) -> io::Result<()> {
        #[cfg(test)]
        if self.take_back_fails {
            return Err(io::Error::other("take-back failed (test)"));
        }
        let Some(file) = &mut self.file else {
            return Ok(());
        };
        file.set_len(appended.start)?;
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
    Ok((ledger, Journal::on(file)))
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

impl From<&Entry> for StoredEntry {
    fn from(entry: &Entry) -> Self {
        Self {
            key: key_text(entry.key),
            claim: (&entry.claim).into(),
            events: entry.events.iter().map(StoredEvent::from).collect(),
        }
    }
}

impl StoredEntry {
    /// The entry read back, every value through the border's parsers.
    pub(crate) fn parse(self) -> Result<Entry, Reject> {
        Ok(Entry {
            key: parse_key(self.key)?,
            claim: self.claim.parse()?,
            events: self
                .events
                .into_iter()
                .map(StoredEvent::parse)
                .collect::<Result<_, _>>()?,
        })
    }
}
