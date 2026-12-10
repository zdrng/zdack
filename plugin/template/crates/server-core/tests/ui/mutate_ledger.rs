// A shell cannot reach into the ledger: its state is private, so it can neither replace nor
// read it. Only `transact` changes it.
use server_core::{Ledger, State};

fn main() {
    let mut ledger = Ledger::default();
    ledger.state = State::default();
}
