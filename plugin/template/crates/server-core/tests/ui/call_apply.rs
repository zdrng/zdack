// A shell cannot apply events itself: `apply` and `apply_all` are crate-private. State changes
// only through `Tx::commit`, with a decision of the same transaction.
use server_core::logic::{apply, apply_all};

fn main() {}
