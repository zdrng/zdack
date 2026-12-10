//! What a property says about one step: it held, it was violated, or it said nothing.
//!
//! Most properties are conditional: "if the owner completes their todo, it is done afterwards";
//! "every deleted todo stays deleted". On a step where the premise does not hold (no complete,
//! nothing deleted yet), the property is true without saying anything. A property that is only
//! ever true that way is **vacuous**: it was never checked, even though every check is green.
//! That is why a property returns a [`Verdict`], not a `bool`: the model checker records which
//! properties ever applied and fails on one that never did (the world is too small, or the
//! premise can never hold).
//!
//! Turning a `bool` property into a `Verdict` never changes when it is violated: a `false` stays
//! [`Verdict::Violated`]; only a `true` is split into [`Verdict::Holds`] and
//! [`Verdict::NotApplicable`].

/// What one property says about one step.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Verdict {
    /// The premise held, and so did the conclusion: the property was checked and passed.
    Holds,
    /// The premise held and the conclusion did not.
    Violated,
    /// The premise did not hold: the property says nothing about this step.
    NotApplicable,
}

impl Verdict {
    /// An unconditional property: it always applies.
    #[must_use]
    pub const fn of(conclusion: bool) -> Self {
        if conclusion {
            Self::Holds
        } else {
            Self::Violated
        }
    }

    /// "If `premise`, then `conclusion`". Says nothing when the premise does not hold.
    #[must_use]
    pub const fn when(premise: bool, conclusion: bool) -> Self {
        if premise {
            Self::of(conclusion)
        } else {
            Self::NotApplicable
        }
    }

    /// "For every case, …": each item is one case's conclusion. Says nothing when there is no
    /// case (every deleted todo, and nothing is deleted), violated when one case fails.
    #[must_use]
    pub fn every(cases: impl IntoIterator<Item = bool>) -> Self {
        cases
            .into_iter()
            .fold(Self::NotApplicable, |verdict, case| match (verdict, case) {
                (Self::Violated, _) | (Self::Holds | Self::NotApplicable, false) => Self::Violated,
                (Self::Holds | Self::NotApplicable, true) => Self::Holds,
            })
    }

    /// Whether the property was violated.
    #[must_use]
    pub const fn is_violated(self) -> bool {
        matches!(self, Self::Violated)
    }

    /// Whether the property said something about the step (its premise held).
    #[must_use]
    pub const fn applies(self) -> bool {
        !matches!(self, Self::NotApplicable)
    }
}

/// The first violated property of a judged step, by its name.
///
/// # Errors
/// The name of the first property whose verdict is [`Verdict::Violated`].
pub fn first_violated(judged: &[(Verdict, &'static str)]) -> Result<(), &'static str> {
    match judged.iter().find(|(verdict, _)| verdict.is_violated()) {
        Some((_, name)) => Err(name),
        None => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::Verdict::{Holds, NotApplicable, Violated};
    use super::{Verdict, first_violated};

    #[test]
    fn of_and_when_keep_every_violation() {
        assert_eq!(
            (Verdict::of(true), Verdict::of(false)),
            (Holds, Violated),
            "an unconditional property always applies"
        );
        assert_eq!(
            [
                Verdict::when(true, true),
                Verdict::when(true, false),
                Verdict::when(false, true),
                Verdict::when(false, false),
            ],
            [Holds, Violated, NotApplicable, NotApplicable],
            "only a premise that holds applies"
        );
    }

    #[test]
    fn every_says_nothing_without_a_case() {
        assert_eq!(Verdict::every([]), NotApplicable, "no case");
        assert_eq!(Verdict::every([true, true]), Holds, "all hold");
        assert_eq!(Verdict::every([false, true]), Violated, "the first fails");
        assert_eq!(Verdict::every([true, false]), Violated, "the last fails");
    }

    #[test]
    fn applies_and_is_violated() {
        assert_eq!(
            [Holds, Violated, NotApplicable].map(|v| (v.applies(), v.is_violated())),
            [(true, false), (true, true), (false, false)],
            "a verdict's two questions"
        );
    }

    #[test]
    fn first_violated_names_the_first() {
        assert_eq!(
            first_violated(&[(Holds, "P1"), (NotApplicable, "P2")]),
            Ok(()),
            "nothing violated"
        );
        assert_eq!(
            first_violated(&[(Holds, "P1"), (Violated, "P2"), (Violated, "P3")]),
            Err("P2"),
            "the first violated property"
        );
    }
}
