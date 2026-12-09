// Nobody outside the core can build an inconsistent state.
fn main() {
    let mut s = server_core::State::default();
    s.next_id = 0;
}
