// That we asked for something does not make it so.
fn show(_fact: domain::Observed<bool>) {}

fn main() {
    let asked = domain::Requested::new(true);
    show(asked);
}
