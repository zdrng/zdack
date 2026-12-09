//! Property tests: random inputs, every property must hold for ALL of them.

use crate::{Cents, IdempotencyKey, NonEmpty, Title, Untrusted};
use proptest::prelude::*;

proptest! {
    /// Every accepted title satisfies the domain rules.
    #[test]
    fn accepted_titles_satisfy_rules(raw in ".{0,300}") {
        if let Ok(t) = Untrusted::new(raw).parse::<Title>() {
            prop_assert!(!t.as_str().is_empty(), "empty title accepted");
            prop_assert!(t.as_str().chars().count() <= Title::MAX_CHARS, "overlong title accepted");
            prop_assert_eq!(t.as_str(), t.as_str().trim());
        }
    }

    /// Parsing is idempotent: a valid title stays the same when parsed again.
    #[test]
    fn title_parse_is_idempotent(raw in ".{0,300}") {
        if let Ok(t) = Untrusted::new(raw).parse::<Title>() {
            prop_assert_eq!(Untrusted::new(t.as_str().to_owned()).parse::<Title>(), Ok(t.clone()));
        }
    }

    /// Every key round-trips through its hex form, with and without hyphens.
    #[test]
    fn idempotency_key_roundtrip(raw: u128) {
        let hex = format!("{raw:032x}");
        let mut uuid = String::new();
        for (i, c) in hex.chars().enumerate() {
            if [8, 12, 16, 20].contains(&i) {
                uuid.push('-');
            }
            uuid.push(c);
        }
        prop_assert_eq!(Untrusted::new(hex).parse::<IdempotencyKey>(), Ok(IdempotencyKey::from_raw(raw)));
        prop_assert_eq!(Untrusted::new(uuid).parse::<IdempotencyKey>(), Ok(IdempotencyKey::from_raw(raw)));
    }

    /// The sum is `None` exactly when the real sum does not fit.
    #[test]
    fn cents_sum_is_exact_or_none(items in proptest::collection::vec(any::<u64>(), 0..8)) {
        let real: u128 = items.iter().map(|x| u128::from(*x)).sum();
        let cents: Vec<Cents> = items.iter().map(|x| Cents::new(*x)).collect();
        match Cents::sum(&cents) {
            Some(s) => prop_assert_eq!(u128::from(s.get()), real),
            None => prop_assert!(real > u128::from(u64::MAX), "overflow reported for a fitting sum"),
        }
    }

    /// Keys keep their value.
    #[test]
    fn idempotency_key_get_roundtrip(raw: u128) {
        prop_assert_eq!(IdempotencyKey::from_raw(raw).get(), raw);
    }

    /// Subtraction is exact or refused (never below zero).
    #[test]
    fn cents_sub_is_exact_or_none(a: u64, b: u64) {
        match Cents::new(a).checked_sub(Cents::new(b)) {
            Some(d) => prop_assert_eq!(u128::from(d.get()).checked_add(u128::from(b)), Some(u128::from(a))),
            None => prop_assert!(b > a, "refused a valid subtraction"),
        }
    }

    /// Price times quantity is exact or refused.
    #[test]
    fn cents_times_is_exact_or_none(price in prop_oneof![0..1_000_000_000_u64, any::<u64>()], qty: u32) {
        let real = u128::from(price).checked_mul(u128::from(qty)).unwrap();
        match Cents::new(price).checked_times(qty) {
            Some(t) => prop_assert_eq!(u128::from(t.get()), real),
            None => prop_assert!(real > u128::from(u64::MAX), "refused a fitting product"),
        }
    }

    /// Pushing appends at the end.
    #[test]
    fn non_empty_push_appends(items in proptest::collection::vec(any::<u8>(), 1..8), extra: u8) {
        let mut ne = NonEmpty::from_vec(items.clone()).unwrap();
        ne.push(extra);
        let mut expected = items;
        expected.push(extra);
        prop_assert_eq!(ne.into_vec(), expected);
    }

    /// `NonEmpty` keeps every element in order and never reports length zero.
    #[test]
    fn non_empty_roundtrip(items in proptest::collection::vec(any::<u8>(), 0..16)) {
        match NonEmpty::from_vec(items.clone()) {
            None => prop_assert!(items.is_empty(), "non-empty vector rejected"),
            Some(ne) => {
                prop_assert_eq!(ne.len().get(), items.len());
                prop_assert_eq!(ne.iter().copied().collect::<Vec<_>>(), items.clone());
                prop_assert_eq!(ne.into_vec(), items);
            }
        }
    }
}

#[test]
fn title_boundaries() {
    let max = "x".repeat(Title::MAX_CHARS);
    assert!(
        Untrusted::new(max.clone()).parse::<Title>().is_ok(),
        "exactly MAX_CHARS must be allowed"
    );
    assert!(
        Untrusted::new(max + "x").parse::<Title>().is_err(),
        "MAX_CHARS + 1 must be rejected"
    );
    assert!(
        Untrusted::new("   ".to_owned()).parse::<Title>().is_err(),
        "whitespace only must be rejected"
    );
}

#[test]
fn malformed_keys_are_rejected() {
    for raw in [
        "",
        "xyz",
        "0123456789abcdef0123456789abcde",
        "0123456789abcdef0123456789abcdefa",
        "g123456789abcdef0123456789abcdef",
    ] {
        assert!(
            Untrusted::new(raw.to_owned())
                .parse::<IdempotencyKey>()
                .is_err(),
            "accepted {raw:?}"
        );
    }
}

#[test]
fn secrets_and_untrusted_do_not_leak_in_debug() {
    let s = crate::Secret::new("hunter2");
    let u = Untrusted::new("hunter2");
    assert_eq!(
        format!("{s:?}"),
        "Secret([REDACTED])",
        "Secret Debug output changed"
    );
    assert_eq!(
        format!("{u:?}"),
        "Untrusted(..)",
        "Untrusted Debug output changed"
    );
}
