// A decision made in one transaction cannot be committed by another, even while both are open:
// each transaction has its own invariant brand, and `Decision<'a>` is not `Decision<'b>`.
// (With a plain, covariant lifetime instead of the invariant brand, this compiles.)
use domain::IdempotencyKey;
use server_core::{Envelope, GuestCmd, Ledger, Request};

fn main() {
    let envelope = Envelope {
        key: IdempotencyKey::from_raw(1),
        request: Request::Guest(GuestCmd::Log { message: String::new() }),
    };
    let (mut a, mut b) = (Ledger::default(), Ledger::default());
    a.transact(|tx_a| {
        b.transact(|tx_b| {
            let decided_on_a = tx_a.decide(&envelope);
            let _ = tx_b.commit(decided_on_a, |_| Ok::<(), ()>(()));
        })
    });
}
