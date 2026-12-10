// A decision cannot leave its transaction: `transact`'s closure is generic over the
// transaction's brand, and the result type cannot name it. So a decision cannot be committed
// later, after other commits changed the state it was made on.
use domain::IdempotencyKey;
use server_core::{Envelope, GuestCmd, Ledger, Request};

fn main() {
    let envelope = Envelope {
        key: IdempotencyKey::from_raw(1),
        request: Request::Guest(GuestCmd::Log { message: String::new() }),
    };
    let mut ledger = Ledger::default();
    let _stale = ledger.transact(|tx| tx.decide(&envelope));
}
