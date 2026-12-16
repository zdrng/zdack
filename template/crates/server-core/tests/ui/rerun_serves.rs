// A ledger given up for rerunning a request log never serves again: who asked, as a log claims
// it, changes only a ledger that nothing can take back out of its `Rerun`.
use server_core::{Ledger, Rerun};

fn serve(_: &mut Ledger) {}

fn main() {
    let mut rerun: Rerun = Ledger::default().rerun();
    serve(&mut rerun.ledger);
}
