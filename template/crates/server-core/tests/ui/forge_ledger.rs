// A shell cannot build a ledger around a state of its own: only `Ledger::default` (empty) and
// `Ledger::restore` (a journal the core decides again, entry by entry) make one.
use server_core::{Ledger, State};

fn main() {
    let _ = Ledger { state: State::default() };
}
