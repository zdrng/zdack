// A shell cannot make up a view: only the core builds a TodoView, from a `Sees` witness.
use domain::{Title, TodoId, Untrusted};
use server_core::TodoView;

fn main() {
    let title: Title = Untrusted::new("t".to_owned()).parse().unwrap();
    let _ = TodoView { id: TodoId::from_raw(0), title, done: false };
}
