// A shell cannot reach into the app state; it only gets the ViewModel.
fn main() {
    let m = app_core::Model::default();
    let _peek = m.draft;
}
