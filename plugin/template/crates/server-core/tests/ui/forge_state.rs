// A shell cannot mutate State: its fields are private, so the only way to change it is a
// ledger commit of a decision the core made.
fn main() {
    let mut s = server_core::State::default();
    s.next_id = 0;
}
