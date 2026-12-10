//! A debug string is a read path too. Outside the core (this test links the crate as a shell
//! does), `State`'s `Debug` shows nothing of its content; reads go through `query`.

use domain::{IdempotencyKey, Secret, Title, Untrusted, UserId};
use server_core::{Actor, Envelope, Request, Sessions, State, UserCmd, apply_all, decide};

#[test]
fn state_debug_shows_no_content() {
    let mut sessions = Sessions::default();
    sessions.insert(Secret::new("token".to_owned()), UserId::from_raw(1));
    let Actor::User(alice) = sessions.authenticate(Some(&Secret::new("token".to_owned()))) else {
        panic!("the token is registered");
    };
    let title: Title = Untrusted::new("secret plan".to_owned()).parse().unwrap();
    let envelope = Envelope {
        key: IdempotencyKey::from_raw(1),
        request: Request::User(alice, UserCmd::Create { title }),
    };
    let events = decide(&State::default(), &envelope).unwrap();
    let state = apply_all(State::default(), &events);
    assert_ne!(state, State::default(), "the todo was created");
    assert_eq!(format!("{state:?}"), "State { .. }");
}
