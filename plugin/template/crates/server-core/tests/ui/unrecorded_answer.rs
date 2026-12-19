// A decision is only data until it is committed: a shell cannot read what it came to, so the
// only answer it can give is the outcome `commit` returns, once the request's record (its log
// line and journal entry) was written. Nothing is answered whose record failed.
use domain::IdempotencyKey;
use server_core::{Envelope, GuestCmd, Ledger, Request};

fn main() {
    let envelope = Envelope {
        key: IdempotencyKey::from_raw(1),
        request: Request::Guest(GuestCmd::Log { message: String::new() }),
    };
    let mut ledger = Ledger::default();
    let _answered = ledger.transact(|tx| tx.decide(&envelope).outcome.is_ok());
}
