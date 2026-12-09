// A create call cannot carry an unvalidated string.
use app_core::ApiCall;
use domain::IdempotencyKey;

fn main() {
    let _ = ApiCall::CreateTodo { title: String::from(""), key: IdempotencyKey::from_raw(1) };
}
