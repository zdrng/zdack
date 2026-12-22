// There is no conversion from a request to a fact either.
fn main() {
    let asked = domain::Requested::new(true);
    let _fact: domain::Observed<bool> = asked.into();
}
