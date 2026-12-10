// A decision cannot be kept for a later transaction, not even by smuggling it out through a
// captured variable: committing it after its own transaction ended does not compile.
use domain::IdempotencyKey;
use server_core::{Envelope, GuestCmd, Ledger, Request};

fn main() {
    let envelope = Envelope {
        key: IdempotencyKey::from_raw(1),
        request: Request::Guest(GuestCmd::Log { message: String::new() }),
    };
    let mut ledger = Ledger::default();
    let mut kept = None;
    ledger.transact(|tx| kept = Some(tx.decide(&envelope)));
    ledger.transact(|tx| {
        if let Some(decision) = kept {
            let _ = tx.commit(decision, |_| Ok::<(), ()>(()));
        }
    });
}
