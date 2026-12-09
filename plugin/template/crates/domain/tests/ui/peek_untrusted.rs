// Raw input cannot be read without parsing it into a domain type.
fn main() {
    let raw = domain::Untrusted::new(String::from("hello"));
    let _peek: String = raw.0;
}
