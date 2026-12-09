// Nobody outside the core can forge a proof of login.
use domain::UserId;
use server_core::Authenticated;

fn main() {
    let _fake = Authenticated { user: UserId::from_raw(1) };
}
