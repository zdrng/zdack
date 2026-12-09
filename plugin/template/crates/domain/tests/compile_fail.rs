//! Negative proofs: this code MUST NOT compile.
//! The expected compiler message lives next to each case as .stderr and is compared exactly.
//! Adding a case: `TRYBUILD=overwrite cargo test --test compile_fail`, review the .stderr, commit it.

#[test]
fn illegal_code_does_not_compile() {
    let t = trybuild::TestCases::new();
    t.compile_fail("tests/ui/*.rs");
}
