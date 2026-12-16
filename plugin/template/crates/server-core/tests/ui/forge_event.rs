// A shell cannot construct an Event: events come only from `decide`, made from a capability
// or a witness. `Event` is a struct with a private field, so the seal is structural: an
// `EventKind` (plain data, any variant, present or future) can be written down, but nothing
// outside the core turns it into an `Event`.
use server_core::{Event, EventKind};

fn main() {
    let kind = EventKind::Logged { actor: None, message: String::new() };
    let _ = Event(kind.clone());
    let _ = Event::new(kind);
}
