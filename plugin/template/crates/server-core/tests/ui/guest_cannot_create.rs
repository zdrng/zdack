// A guest request has no way to express anything but logging.
use server_core::{GuestCmd, Request};

fn main() {
    let _ = Request::Guest(GuestCmd::Create);
}
