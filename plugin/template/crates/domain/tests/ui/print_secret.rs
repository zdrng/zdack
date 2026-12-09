// A secret cannot be printed.
fn main() {
    let token = domain::Secret::new(String::from("hunter2"));
    println!("{token}");
}
