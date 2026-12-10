// A shell cannot construct an Event: events come only from `decide`, made from a capability
// or a witness. Every variant is #[non_exhaustive], so none can be written outside the core,
// not even with valid parts.
use domain::{IdempotencyKey, Title, TodoId, Untrusted, UserId};
use server_core::Event;

fn main() {
    let title: Title = Untrusted::new("t".to_owned()).parse().unwrap();
    let _ = Event::Created { id: TodoId::from_raw(0), owner: UserId::from_raw(1), title };
    let _ = Event::Completed { id: TodoId::from_raw(0), by: UserId::from_raw(1) };
    let _ = Event::Deleted { id: TodoId::from_raw(0), by: UserId::from_raw(1) };
    let _ = Event::Logged { actor: None, message: String::new() };
    let _ = Event::KeyUsed { key: IdempotencyKey::from_raw(1) };
}
