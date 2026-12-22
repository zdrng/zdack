//! Random attacks on a real program outside.
//!
//! The model checker explores what we *believe* about a program. [`attack`] runs random action
//! sequences against the program itself and judges after every step. A failure is shrunk to a
//! short sequence and comes with its seed, so it can be replayed.
//!
//! It finds only what its actions trigger and its judge can observe. A quiet attack is a test
//! result, never a proof.

use std::fmt::Debug;

/// How much to try.
#[derive(Clone, Copy, Debug)]
pub struct Plan {
    /// The first seed; run `n` uses `seed + n`.
    pub seed: u64,
    /// How many sequences.
    pub runs: u64,
    /// Actions per sequence.
    pub steps: usize,
}

/// A sequence of actions after which the judge objected.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Finding<A> {
    /// The seed that produced it: `Plan { seed, runs: 1, .. }` finds it again.
    pub seed: u64,
    /// The shrunk sequence. Leaving out any single action makes the failure go away.
    pub actions: Vec<A>,
    /// What the judge said after the last action.
    pub message: String,
}

/// A small deterministic generator (`SplitMix64`), so that a seed means the same run everywhere.
#[derive(Clone, Debug)]
pub struct Dice(u64);

impl Dice {
    /// The generator for `seed`.
    #[must_use]
    pub const fn new(seed: u64) -> Self {
        Self(seed)
    }

    /// The next number.
    pub const fn roll(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    /// One of `items`, or `None` when there are none.
    pub fn pick<'a, T>(&mut self, items: &'a [T]) -> Option<&'a T> {
        let len = u64::try_from(items.len()).ok()?;
        let index = self.roll().checked_rem(len)?;
        items.get(usize::try_from(index).ok()?)
    }
}

/// Runs `actions` in a fresh world. The first objection, with the number of actions it took.
fn replay_until<W, A>(
    start: &impl Fn() -> W,
    step: &impl Fn(&mut W, &A) -> Result<(), String>,
    actions: &[A],
) -> Option<(usize, String)> {
    let mut world = start();
    actions
        .iter()
        .enumerate()
        .find_map(|(n, a)| step(&mut world, a).err().map(|e| (n.saturating_add(1), e)))
}

/// Attacks: random sequences from `actions`, each in a fresh world.
///
/// * `start()` starts the real program and our side of it.
/// * `step(world, action)` applies the action to both, then compares what can be observed;
///   `Err(message)` is an objection. It must be deterministic, or a finding cannot be shrunk.
///
/// # Errors
/// The first [`Finding`], shrunk.
pub fn attack<W, A>(
    plan: Plan,
    actions: &[A],
    start: impl Fn() -> W,
    step: impl Fn(&mut W, &A) -> Result<(), String>,
) -> Result<(), Finding<A>>
where
    A: Clone + Debug,
{
    for run in 0..plan.runs {
        let seed = plan.seed.wrapping_add(run);
        let mut dice = Dice::new(seed);
        let sequence: Vec<A> = (0..plan.steps)
            .filter_map(|_| dice.pick(actions).cloned())
            .collect();
        if let Some((length, message)) = replay_until(&start, &step, &sequence) {
            let failing = sequence.into_iter().take(length).collect();
            return Err(shrink(seed, failing, message, &start, &step));
        }
    }
    Ok(())
}

/// Leaves out one action at a time for as long as some objection remains.
fn shrink<W, A: Clone>(
    seed: u64,
    mut actions: Vec<A>,
    mut message: String,
    start: &impl Fn() -> W,
    step: &impl Fn(&mut W, &A) -> Result<(), String>,
) -> Finding<A> {
    let mut at = 0;
    while at < actions.len() {
        let mut shorter = actions.clone();
        shorter.remove(at);
        if let Some((length, objection)) = replay_until(start, step, &shorter) {
            shorter.truncate(length);
            actions = shorter;
            message = objection;
            at = 0;
        } else {
            at = at.saturating_add(1);
        }
    }
    Finding {
        seed,
        actions,
        message,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PLAN: Plan = Plan {
        seed: 1,
        runs: 50,
        steps: 30,
    };

    #[expect(
        clippy::trivially_copy_pass_by_ref,
        reason = "`attack` hands every action over by reference"
    )]
    /// Objects once an `a` was followed, at any distance, by a `b`.
    fn a_then_b(seen_a: &mut bool, action: &char) -> Result<(), String> {
        match action {
            'a' => *seen_a = true,
            'b' if *seen_a => return Err("b after a".into()),
            _ => {}
        }
        Ok(())
    }

    #[test]
    fn a_failure_is_shrunk_to_what_it_needs() {
        let found = attack(PLAN, &['a', 'b', 'c', 'd'], || false, a_then_b).unwrap_err();
        assert_eq!(found.actions, ['a', 'b'], "nothing left out, nothing extra");
        assert_eq!(found.message, "b after a", "the judge's words");
    }

    #[test]
    fn a_seed_replays_its_finding() {
        let actions = ['a', 'b', 'c', 'd'];
        let found = attack(PLAN, &actions, || false, a_then_b).unwrap_err();
        let again = Plan {
            seed: found.seed,
            runs: 1,
            ..PLAN
        };
        assert_eq!(
            attack(again, &actions, || false, a_then_b),
            Err(found),
            "one run with the seed finds the same"
        );
    }

    #[test]
    fn a_program_that_does_nothing_wrong_is_left_alone() {
        assert_eq!(
            attack(PLAN, &['a', 'c'], || false, a_then_b),
            Ok(()),
            "no b, no objection"
        );
    }
}
