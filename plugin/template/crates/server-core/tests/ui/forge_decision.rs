// A shell cannot make up a decision: only `Tx::decide` builds one, on the transaction's snapshot.
use domain::IdempotencyKey;
use server_core::{Accepted, Decision, Envelope, GuestCmd, Request};

fn main() {
    let envelope = Envelope {
        key: IdempotencyKey::from_raw(1),
        request: Request::Guest(GuestCmd::Log { message: String::new() }),
    };
    let _ = Decision { envelope, outcome: Ok(Accepted::Now(Vec::new())), brand: std::marker::PhantomData };
}
