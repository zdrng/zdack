// One transaction, one commit: `commit` consumes the transaction, so a second decision of the
// same snapshot cannot be committed after the first changed the state.
use domain::IdempotencyKey;
use server_core::{Envelope, GuestCmd, Ledger, Request};

fn main() {
    let envelope = Envelope {
        key: IdempotencyKey::from_raw(1),
        request: Request::Guest(GuestCmd::Log { message: String::new() }),
    };
    let mut ledger = Ledger::default();
    ledger.transact(|tx| {
        let first = tx.decide(&envelope);
        let second = tx.decide(&envelope);
        let _ = tx.commit(first, |_| Ok::<(), ()>(()));
        let _ = tx.commit(second, |_| Ok::<(), ()>(()));
    });
}
