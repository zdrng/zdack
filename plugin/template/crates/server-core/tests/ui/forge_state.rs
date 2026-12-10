// A shell cannot mutate State: its fields are private, so the only way to change it is
// applying events the core decided.
fn main() {
    let mut s = server_core::State::default();
    s.next_id = 0;
}
