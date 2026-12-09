//! Generates Kotlin/Swift bindings:
//! `cargo run -p bindgen --bin uniffi-bindgen -- generate --library <lib> --language kotlin --out-dir <dir>`

fn main() {
    uniffi::uniffi_bindgen_main();
}
