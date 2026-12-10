//! # testkit – exhaustive, bounded model checking for pure state machines
//!
//! Used ONLY as a dev-dependency, so core crates stay dependency-free.
//!
//! [`explore`] starts at an initial state, applies every input in every reachable
//! state (breadth-first, up to `max_depth` steps) and runs a check on each transition.
//! Because the search is breadth-first, the first violation it reports comes with the
//! **shortest** input sequence that reaches it.

use std::collections::{BTreeMap, VecDeque};
use std::fmt::Debug;

/// Search bounds.
#[derive(Clone, Copy, Debug)]
pub struct Bounds {
    /// Maximum number of steps from the initial state.
    pub max_depth: usize,
    /// Safety valve: stop with an error when more states than this are reached.
    pub max_states: usize,
}

/// What was explored.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Stats {
    /// Distinct reachable states visited.
    pub states: usize,
    /// Transitions checked.
    pub transitions: usize,
}

/// A failed check with its shortest counterexample.
#[derive(Debug)]
pub struct Violation<S, I> {
    /// Shortest input sequence from the initial state to `state`.
    pub trace: Vec<I>,
    /// The state in which `input` violated the check.
    pub state: S,
    /// The offending input.
    pub input: I,
    /// The check's message.
    pub message: String,
}

/// Why exploration failed.
#[derive(Debug)]
pub enum Failure<S, I> {
    /// A check failed.
    Violation(Box<Violation<S, I>>),
    /// The state space is larger than `Bounds::max_states`. Shrink the world.
    TooManyStates(usize),
}

/// Explores all states reachable from `initial` and checks every transition.
///
/// * `step(state, input)` returns the next state.
/// * `check(state, input)` returns `Err(message)` if the transition violates the spec.
///
/// # Errors
/// [`Failure::Violation`] with the shortest trace, or [`Failure::TooManyStates`].
pub fn explore<S, I, Step, Check>(
    initial: S,
    inputs: &[I],
    bounds: Bounds,
    step: Step,
    mut check: Check,
) -> Result<Stats, Failure<S, I>>
where
    S: Clone + Ord + Debug,
    I: Clone + Debug,
    Step: Fn(&S, &I) -> S,
    Check: FnMut(&S, &I) -> Result<(), String>,
{
    // parent[state] = (previous state, index of the input that led here)
    let mut parent: BTreeMap<S, Option<(S, usize)>> = BTreeMap::new();
    parent.insert(initial.clone(), None);
    let mut queue = VecDeque::from([(initial, 0_usize)]);
    let mut transitions = 0_usize;

    while let Some((state, depth)) = queue.pop_front() {
        for (index, input) in inputs.iter().enumerate() {
            transitions = transitions.saturating_add(1);
            if let Err(message) = check(&state, input) {
                return Err(Failure::Violation(Box::new(Violation {
                    trace: trace_to(&parent, &state, inputs),
                    state,
                    input: input.clone(),
                    message,
                })));
            }
            if depth < bounds.max_depth {
                let next = step(&state, input);
                if !parent.contains_key(&next) {
                    parent.insert(next.clone(), Some((state.clone(), index)));
                    if parent.len() > bounds.max_states {
                        return Err(Failure::TooManyStates(parent.len()));
                    }
                    queue.push_back((next, depth.saturating_add(1)));
                }
            }
        }
    }
    Ok(Stats {
        states: parent.len(),
        transitions,
    })
}

fn trace_to<S: Ord + Clone, I: Clone>(
    parent: &BTreeMap<S, Option<(S, usize)>>,
    target: &S,
    inputs: &[I],
) -> Vec<I> {
    let mut trace = Vec::new();
    let mut current = target.clone();
    while let Some(Some((previous, index))) = parent.get(&current) {
        if let Some(input) = inputs.get(*index) {
            trace.push(input.clone());
        }
        current = previous.clone();
    }
    trace.reverse();
    trace
}

/// Asserts that exploration passed, with a readable counterexample if not.
///
/// # Panics
/// On any [`Failure`]. Intended for tests.
#[expect(
    clippy::panic,
    reason = "test helper: a panic is how a test reports failure"
)]
#[must_use = "inspect or print the stats, or bind them to `_`"]
pub fn assert_holds<S: Debug, I: Debug>(result: Result<Stats, Failure<S, I>>) -> Stats {
    match result {
        Ok(stats) => stats,
        Err(Failure::Violation(v)) => panic!(
            "SPECIFICATION VIOLATED: {}\n  shortest trace: {:#?}\n  state: {:#?}\n  input: {:#?}",
            v.message, v.trace, v.state, v.input
        ),
        Err(Failure::TooManyStates(n)) => {
            panic!("state space too large ({n} states): shrink the world or the depth")
        }
    }
}

/// Asserts that exploration FAILED with a violation. Used for the "spec has teeth" test:
/// a deliberately broken implementation must be caught by the specification.
///
/// # Panics
/// If the broken implementation passed, i.e. the specification is too weak.
#[expect(
    clippy::panic,
    reason = "test helper: a panic is how a test reports failure"
)]
#[expect(
    clippy::needless_pass_by_value,
    reason = "takes ownership so callers can pass `explore(..)` directly"
)]
pub fn assert_caught<S: Debug, I: Debug>(name: &str, result: Result<Stats, Failure<S, I>>) {
    match result {
        Err(Failure::Violation(_)) => {}
        Ok(stats) => panic!(
            "SPECIFICATION TOO WEAK: the broken implementation `{name}` passed every check ({} states). Add a property that rules it out.",
            stats.states
        ),
        Err(Failure::TooManyStates(n)) => {
            panic!("state space too large ({n} states) while checking `{name}`")
        }
    }
}

/// Asserts that exploration FAILED with a violation of `property`: the violation's message
/// starts with it (e.g. `"P4"`). A teeth test that names the property shows that the broken
/// implementation is caught for the intended reason, not by accident.
///
/// # Panics
/// If the broken implementation passed, or was caught by another property.
#[expect(
    clippy::panic,
    reason = "test helper: a panic is how a test reports failure"
)]
pub fn assert_caught_by<S: Debug, I: Debug>(
    name: &str,
    property: &str,
    result: Result<Stats, Failure<S, I>>,
) {
    match result {
        Err(Failure::Violation(v)) if v.message.starts_with(property) => {}
        Err(Failure::Violation(v)) => panic!(
            "`{name}` was caught by {} instead of {property}\n  shortest trace: {:#?}",
            v.message, v.trace
        ),
        Ok(stats) => panic!(
            "SPECIFICATION TOO WEAK: the broken implementation `{name}` passed every check ({} states). Add a property that rules it out.",
            stats.states
        ),
        Err(Failure::TooManyStates(n)) => {
            panic!("state space too large ({n} states) while checking `{name}`")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const BOUNDS: Bounds = Bounds {
        max_depth: 10,
        max_states: 1_000,
    };

    /// A counter that must never exceed 3. Inputs: +1, +2.
    #[expect(
        clippy::trivially_copy_pass_by_ref,
        reason = "signature required by `explore`"
    )]
    fn step(s: &u8, i: &u8) -> u8 {
        s.saturating_add(*i)
    }

    #[test]
    fn finds_the_shortest_counterexample() {
        let result = explore(0_u8, &[1, 2], BOUNDS, step, |s, i| {
            if s.saturating_add(*i) > 3 {
                Err("over 3".into())
            } else {
                Ok(())
            }
        });
        match result {
            Err(Failure::Violation(v)) => {
                let Violation {
                    trace,
                    state,
                    input,
                    ..
                } = *v;
                // Shortest: 0 -(+2)-> 2, then +2 → 4.
                assert_eq!(
                    (trace, state, input),
                    (vec![2], 2, 2),
                    "not the shortest trace"
                );
            }
            other => panic!("expected a violation, got {other:?}"),
        }
    }

    #[test]
    fn counts_states_and_transitions() {
        let stats = assert_holds(explore(
            0_u8,
            &[0, 1],
            Bounds {
                max_depth: 3,
                max_states: 100,
            },
            step,
            |_, _| Ok(()),
        ));
        assert_eq!(stats.states, 4, "states 0..=3");
    }

    #[test]
    fn stops_on_too_many_states() {
        let r = explore(
            0_u8,
            &[1],
            Bounds {
                max_depth: 200,
                max_states: 5,
            },
            step,
            |_, _| Ok(()),
        );
        assert!(
            matches!(r, Err(Failure::TooManyStates(_))),
            "safety valve did not trigger"
        );
    }
}
