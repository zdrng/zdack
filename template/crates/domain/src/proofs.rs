//! Symbolic proofs with Kani (https://github.com/model-checking/kani).
//! `kani::any()` stands for EVERY possible value: Kani checks all of them at once.
//! The property tests in `props.rs` sample these ranges; these harnesses cover all of them.
//!
//! Run:  cargo kani -p domain

use crate::Cents;

/// For EVERY pair of amounts: the sum is exact, or `None` exactly when it does not fit.
#[kani::proof]
fn cents_add_is_exact_or_none() {
    let (a, b): (u64, u64) = (kani::any(), kani::any());
    let real = u128::from(a) + u128::from(b);
    match Cents::new(a).checked_add(Cents::new(b)) {
        Some(s) => {
            assert!(u128::from(s.get()) == real);
        }
        None => {
            assert!(real > u128::from(u64::MAX));
        }
    }
}

/// For EVERY pair of amounts: the difference is exact, or `None` exactly when it would be negative.
#[kani::proof]
fn cents_sub_is_exact_or_none() {
    let (a, b): (u64, u64) = (kani::any(), kani::any());
    match Cents::new(a).checked_sub(Cents::new(b)) {
        Some(d) => {
            assert!(u128::from(d.get()) + u128::from(b) == u128::from(a));
        }
        None => {
            assert!(b > a);
        }
    }
}

/// For EVERY price and quantity: the product is exact, or `None` exactly when it does not fit.
#[kani::proof]
fn cents_times_is_exact_or_none() {
    let (price, qty): (u64, u32) = (kani::any(), kani::any());
    let real = u128::from(price) * u128::from(qty);
    match Cents::new(price).checked_times(qty) {
        Some(t) => {
            assert!(u128::from(t.get()) == real);
        }
        None => {
            assert!(real > u128::from(u64::MAX));
        }
    }
}

/// For EVERY list of up to three amounts: the sum is exact, or `None` exactly when it does not fit.
#[kani::proof]
#[kani::unwind(4)]
fn cents_sum_is_exact_or_none() {
    let raw: [u64; 3] = kani::any();
    // Assumption: a list of up to three amounts, the bound this harness states.
    let len: usize = kani::any_where(|n| *n <= raw.len());
    let items = raw.map(Cents::new);
    let Some(items) = items.get(..len) else {
        return;
    };
    let real: u128 = items.iter().map(|c| u128::from(c.get())).sum();
    match Cents::sum(items) {
        Some(s) => {
            assert!(u128::from(s.get()) == real);
        }
        None => {
            assert!(real > u128::from(u64::MAX));
        }
    }
}
