// A shell cannot read State: no public field, no public getter. Reads go through `query`.
use domain::TodoId;

fn main() {
    let s = server_core::State::default();
    let _ = s.todos.len();
    let _ = s.todo(TodoId::from_raw(0));
}
