//! # testkit – exhaustive, bounded model checking for pure state machines
//!
//! Used ONLY as a dev-dependency, so core crates stay dependency-free.
//!
//! [`explore`] starts at an initial state, applies every input in every reachable
//! state (breadth-first, up to `max_depth` steps) and runs a check on each transition.
//! Because the search is breadth-first, the first violation it reports comes with the
//! **shortest** input sequence that reaches it.
//!
//! [`noninterference`] checks a property of two runs at once (a hyperproperty): every two
//! reachable states an observer cannot tell apart must tell that observer the same thing, for
//! every probe. [`reachable`] lists the states it compares, each with its shortest trace.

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

/// A reachable state and the shortest input sequence from the initial state that reaches it.
#[derive(Clone, Debug)]
pub struct Reached<S, I> {
    /// Shortest input sequence from the initial state to `state`.
    pub trace: Vec<I>,
    /// The state.
    pub state: S,
}

/// A failed two-run check: two states the observer cannot tell apart, told different things.
#[derive(Debug)]
pub struct Leak<S, I> {
    /// The check's message: the property, the probe and both observations.
    pub message: String,
    /// One state, with its trace.
    pub left: Reached<S, I>,
    /// The other state, with its trace.
    pub right: Reached<S, I>,
}

/// Why exploration failed.
#[derive(Debug)]
pub enum Failure<S, I> {
    /// A check failed.
    Violation(Box<Violation<S, I>>),
    /// A two-run check failed.
    Leak(Box<Leak<S, I>>),
    /// The state space is larger than `Bounds::max_states`. Shrink the world.
    TooManyStates(usize),
}

impl<S, I> Failure<S, I> {
    /// The failed check's message, if a check failed.
    fn message(&self) -> Option<&str> {
        match self {
            Self::Violation(v) => Some(&v.message),
            Self::Leak(l) => Some(&l.message),
            Self::TooManyStates(_) => None,
        }
    }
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

/// Every state reachable from `initial` within `bounds`, breadth-first, each with its shortest
/// trace (so the first state of every list is `initial`).
///
/// # Errors
/// [`Failure::TooManyStates`].
pub fn reachable<S, I, Step>(
    initial: S,
    inputs: &[I],
    bounds: Bounds,
    step: Step,
) -> Result<Vec<Reached<S, I>>, Failure<S, I>>
where
    S: Clone + Ord + Debug,
    I: Clone + Debug,
    Step: Fn(&S, &I) -> S,
{
    let mut parent: BTreeMap<S, Option<(S, usize)>> = BTreeMap::new();
    parent.insert(initial.clone(), None);
    let mut queue = VecDeque::from([(initial, 0_usize)]);
    let mut order = Vec::new();
    while let Some((state, depth)) = queue.pop_front() {
        if depth < bounds.max_depth {
            for (index, input) in inputs.iter().enumerate() {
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
        order.push(state);
    }
    Ok(order
        .into_iter()
        .map(|state| Reached {
            trace: trace_to(&parent, &state, inputs),
            state,
        })
        .collect())
}

/// Noninterference over pairs of states (Goguen and Meseguer; as a hyperproperty, Clarkson and
/// Schneider): an observer who cannot tell two states apart must not be able to tell them apart
/// by anything they do either.
///
/// `worlds` are grouped by `low`, what the observer may know of a state. In every group, every
/// state is compared with the group's first (its shortest-trace) state: for every probe, `judge`
/// gets both states and what `observe` says the probe tells the observer in each, and returns
/// `Err(message)` when the two runs differ in a way the property forbids. One state per group is
/// enough: equality is transitive.
///
/// # Errors
/// [`Failure::Leak`] with both states and their shortest traces.
pub fn noninterference<S, I, K, P, O, Low, Observe, Judge>(
    worlds: &[Reached<S, I>],
    probes: &[P],
    low: Low,
    observe: Observe,
    mut judge: Judge,
) -> Result<Stats, Failure<S, I>>
where
    S: Clone,
    I: Clone,
    K: Ord,
    Low: Fn(&S) -> K,
    Observe: Fn(&S, &P) -> O,
    Judge: FnMut(&S, &O, &S, &O) -> Result<(), String>,
{
    let mut groups: BTreeMap<K, Vec<&Reached<S, I>>> = BTreeMap::new();
    for world in worlds {
        groups.entry(low(&world.state)).or_default().push(world);
    }
    let mut compared = 0_usize;
    for group in groups.values() {
        let Some((first, rest)) = group.split_first() else {
            continue;
        };
        for probe in probes {
            let told_first = observe(&first.state, probe);
            for other in rest {
                compared = compared.saturating_add(1);
                let told_other = observe(&other.state, probe);
                if let Err(message) = judge(&first.state, &told_first, &other.state, &told_other) {
                    return Err(Failure::Leak(Box::new(Leak {
                        message,
                        left: (*first).clone(),
                        right: (*other).clone(),
                    })));
                }
            }
        }
    }
    Ok(Stats {
        states: worlds.len(),
        transitions: compared,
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
        Err(Failure::Leak(l)) => panic!(
            "SPECIFICATION VIOLATED: {}\n  one state: {:#?}\n  reached by: {:#?}\n  the other: {:#?}\n  reached by: {:#?}",
            l.message, l.left.state, l.left.trace, l.right.state, l.right.trace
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
        Err(Failure::Violation(_) | Failure::Leak(_)) => {}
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
        Ok(stats) => panic!(
            "SPECIFICATION TOO WEAK: the broken implementation `{name}` passed every check ({} states). Add a property that rules it out.",
            stats.states
        ),
        Err(failure) => match failure.message() {
            Some(message) if message.starts_with(property) => {}
            Some(message) => panic!("`{name}` was caught by {message} instead of {property}"),
            None => panic!("state space too large while checking `{name}`: {failure:?}"),
        },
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

    /// Two counters; the observer may see only the first. Inputs: bump the first, the second.
    #[expect(
        clippy::trivially_copy_pass_by_ref,
        reason = "signature required by `reachable`"
    )]
    fn bump(s: &(u8, u8), i: &bool) -> (u8, u8) {
        if *i {
            (s.0.saturating_add(1), s.1)
        } else {
            (s.0, s.1.saturating_add(1))
        }
    }

    fn worlds() -> Vec<Reached<(u8, u8), bool>> {
        let bounds = Bounds {
            max_depth: 3,
            max_states: 100,
        };
        match reachable((0, 0), &[true, false], bounds, bump) {
            Ok(worlds) => worlds,
            Err(other) => panic!("expected the reachable states, got {other:?}"),
        }
    }

    #[expect(
        clippy::trivially_copy_pass_by_ref,
        reason = "signature required by `noninterference`"
    )]
    fn same(_: &(u8, u8), a: &u8, _: &(u8, u8), b: &u8) -> Result<(), String> {
        if a == b {
            Ok(())
        } else {
            Err(format!("N1: {a} vs {b}"))
        }
    }

    #[test]
    fn lists_every_reachable_state_with_its_shortest_trace() {
        let worlds = worlds();
        assert_eq!(worlds.len(), 10, "(a, b) with a + b <= 3");
        let last = worlds
            .iter()
            .find(|w| w.state == (2, 1))
            .map(|w| w.trace.len());
        assert_eq!(last, Some(3), "shortest trace to (2, 1)");
    }

    #[test]
    fn an_observation_of_what_the_observer_may_see_does_not_interfere() {
        let probes = [1_u8, 2];
        let stats = assert_holds(noninterference(
            &worlds(),
            &probes,
            |s| s.0,
            |s, p| s.0.saturating_add(*p),
            same,
        ));
        assert_eq!(stats.states, 10, "every state took part");
    }

    #[test]
    fn an_observation_of_the_hidden_counter_is_a_leak() {
        let probes = [1_u8];
        let caught = noninterference(
            &worlds(),
            &probes,
            |s| s.0,
            |s, p| s.0.saturating_add(s.1).saturating_add(*p),
            same,
        );
        match caught {
            Err(Failure::Leak(l)) => {
                assert_eq!(
                    l.left.state.0, l.right.state.0,
                    "the observer sees the same"
                );
                assert_ne!(l.left.state.1, l.right.state.1, "the hidden part differs");
            }
            other => panic!("expected a leak, got {other:?}"),
        }
        assert_caught_by(
            "hidden",
            "N1",
            noninterference(&worlds(), &probes, |s| s.0, |s, _| s.1, same),
        );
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
