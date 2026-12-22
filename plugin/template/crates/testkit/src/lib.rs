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
//!
//! Green checks show that the code meets the spec, not that the spec says something. [`survey`]
//! explores like [`explore`] and also records what each transition showed ([`Sighting`]), each
//! with the shortest trace that shows it, for three checks of the spec itself:
//!
//! * **vacuity** ([`never_applied`]): a property whose premise never held was never checked;
//! * **outcome coverage** ([`coverage`]): every kind of input came to every kind of outcome the
//!   spec does not rule out, and never to one it rules out;
//! * the shortest trace to every outcome, for a human to read (each core's `catalogue`).
//!
//! All of that runs on models. [`attack`] runs random actions against a real program.

pub mod attack;

use domain::Verdict;
use std::collections::btree_map::Entry;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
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
    /// A two-run check compared nothing: no two states looked the same to the observer, so it
    /// proved nothing. Extend the world.
    Vacuous(String),
    /// The state space is larger than `Bounds::max_states`. Shrink the world.
    TooManyStates(usize),
}

impl<S, I> Failure<S, I> {
    /// The failed check's message, if a check failed.
    fn message(&self) -> Option<&str> {
        match self {
            Self::Violation(v) => Some(&v.message),
            Self::Leak(l) => Some(&l.message),
            Self::Vacuous(_) | Self::TooManyStates(_) => None,
        }
    }
}

/// What a [`survey`] saw: every label any transition showed, each with the shortest input
/// sequence whose last input showed it.
#[derive(Clone, Debug)]
pub struct Survey<I, L> {
    /// What was explored.
    pub stats: Stats,
    /// Every label seen, with its shortest trace (ending with the input that showed it).
    pub seen: BTreeMap<L, Vec<I>>,
}

/// What a transition can show the vacuity and coverage checks.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Sighting<K> {
    /// The property with this name was judged.
    Judged(&'static str),
    /// The property with this name applied: its premise held, so it was really checked.
    Applied(&'static str),
    /// A kind of input came to a kind of outcome (`K` is the pair, as the spec names them).
    Reached(K),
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
    survey(initial, inputs, bounds, step, |s, i| {
        check(s, i).map(|()| Vec::<()>::new())
    })
    .map(|survey| survey.stats)
}

/// Explores like [`explore`], and records what every transition shows.
///
/// `look(state, input)` checks the transition like `explore`'s `check` and returns its labels
/// (for example [`Sighting`]s from [`judged`]). Because the search is breadth-first, the first
/// transition that shows a label is on a shortest trace to it; that trace is recorded.
///
/// # Errors
/// [`Failure::Violation`] with the shortest trace, or [`Failure::TooManyStates`].
pub fn survey<S, I, L, Step, Look>(
    initial: S,
    inputs: &[I],
    bounds: Bounds,
    step: Step,
    mut look: Look,
) -> Result<Survey<I, L>, Failure<S, I>>
where
    S: Clone + Ord + Debug,
    I: Clone + Debug,
    L: Ord,
    Step: Fn(&S, &I) -> S,
    Look: FnMut(&S, &I) -> Result<Vec<L>, String>,
{
    // parent[state] = (previous state, index of the input that led here)
    let mut parent: BTreeMap<S, Option<(S, usize)>> = BTreeMap::new();
    parent.insert(initial.clone(), None);
    let mut queue = VecDeque::from([(initial, 0_usize)]);
    let mut transitions = 0_usize;
    let mut seen: BTreeMap<L, Vec<I>> = BTreeMap::new();

    while let Some((state, depth)) = queue.pop_front() {
        for (index, input) in inputs.iter().enumerate() {
            transitions = transitions.saturating_add(1);
            match look(&state, input) {
                Err(message) => {
                    return Err(Failure::Violation(Box::new(Violation {
                        trace: trace_to(&parent, &state, inputs),
                        state,
                        input: input.clone(),
                        message,
                    })));
                }
                Ok(labels) => {
                    for label in labels {
                        if let Entry::Vacant(first) = seen.entry(label) {
                            let mut trace = trace_to(&parent, &state, inputs);
                            trace.push(input.clone());
                            first.insert(trace);
                        }
                    }
                }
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
    Ok(Survey {
        stats: Stats {
            states: parent.len(),
            transitions,
        },
        seen,
    })
}

/// What one judged step shows: every property judged, and those that applied.
///
/// # Errors
/// The name of the first violated property.
pub fn judged<K>(verdicts: &[(Verdict, &'static str)]) -> Result<Vec<Sighting<K>>, String> {
    domain::first_violated(verdicts)?;
    Ok(verdicts
        .iter()
        .flat_map(|(verdict, name)| {
            let applied = verdict.applies().then_some(Sighting::Applied(name));
            [Some(Sighting::Judged(name)), applied]
                .into_iter()
                .flatten()
        })
        .collect())
}

/// Vacuity: the properties judged but never seen to apply. Their premise never held, so they
/// were never really checked. Pass the sightings of every world of the model check together
/// (`main.seen.keys().chain(restore.seen.keys())`): a property counts once it applied in one.
#[must_use]
pub fn never_applied<'a, K: 'a>(
    sightings: impl IntoIterator<Item = &'a Sighting<K>>,
) -> Vec<&'static str> {
    let mut judged = BTreeSet::new();
    let mut applied = BTreeSet::new();
    for sighting in sightings {
        match sighting {
            Sighting::Judged(name) => {
                judged.insert(*name);
            }
            Sighting::Applied(name) => {
                applied.insert(*name);
            }
            Sighting::Reached(_) => {}
        }
    }
    judged.difference(&applied).copied().collect()
}

/// What the coverage check found. All three lists empty: every outcome the spec allows was
/// reached, and none it rules out.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Coverage<I, K> {
    /// Allowed outcomes no world reached: the world is too small, or the outcome cannot happen
    /// and the spec does not say why.
    pub missing: Vec<K>,
    /// Outcomes the spec rules out that a world reached, with the statement and the shortest
    /// trace.
    pub contradicted: Vec<(K, &'static str, Vec<I>)>,
    /// Outcomes reached that are not in the universe: the list of kinds is incomplete.
    pub unlisted: Vec<K>,
}

/// Outcome coverage: every pair of the universe that `ruled_out` allows must be reached by some
/// world, no pair it rules out may be, and every pair reached must be in the universe.
#[must_use]
pub fn coverage<I, K>(
    worlds: &[&Survey<I, Sighting<K>>],
    universe: &[K],
    ruled_out: impl Fn(&K) -> Option<&'static str>,
) -> Coverage<I, K>
where
    I: Clone,
    K: Ord + Clone,
{
    let mut reached: BTreeMap<&K, &Vec<I>> = BTreeMap::new();
    for world in worlds {
        for (sighting, trace) in &world.seen {
            if let Sighting::Reached(k) = sighting {
                reached.entry(k).or_insert(trace);
            }
        }
    }
    Coverage {
        missing: universe
            .iter()
            .filter(|k| ruled_out(k).is_none() && !reached.contains_key(k))
            .cloned()
            .collect(),
        contradicted: reached
            .iter()
            .filter_map(|(k, trace)| ruled_out(k).map(|why| ((*k).clone(), why, (*trace).clone())))
            .collect(),
        unlisted: reached
            .keys()
            .filter(|k| !universe.contains(k))
            .map(|k| (*k).clone())
            .collect(),
    }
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
/// A check that compared no two states proved nothing: it fails as [`Failure::Vacuous`].
///
/// # Errors
/// [`Failure::Leak`] with both states and their shortest traces, or [`Failure::Vacuous`].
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
    if compared == 0 {
        return Err(Failure::Vacuous(format!(
            "no two of the {} states look the same to the observer, so nothing was compared",
            worlds.len()
        )));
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
#[must_use = "inspect or print the stats, or bind them to `_`"]
pub fn assert_holds<S: Debug, I: Debug>(result: Result<Stats, Failure<S, I>>) -> Stats {
    result.unwrap_or_else(|failure| fail(failure))
}

/// Asserts that a survey passed, with a readable counterexample if not.
///
/// # Panics
/// On any [`Failure`]. Intended for tests.
#[must_use = "check its sightings: `assert_applied`, `assert_covered`"]
pub fn assert_surveyed<S: Debug, I: Debug, L>(
    result: Result<Survey<I, L>, Failure<S, I>>,
) -> Survey<I, L> {
    result.unwrap_or_else(|failure| fail(failure))
}

#[expect(
    clippy::panic,
    reason = "test helper: a panic is how a test reports failure"
)]
fn fail<S: Debug, I: Debug>(failure: Failure<S, I>) -> ! {
    match failure {
        Failure::Violation(v) => panic!(
            "SPECIFICATION VIOLATED: {}\n  shortest trace: {:#?}\n  state: {:#?}\n  input: {:#?}",
            v.message, v.trace, v.state, v.input
        ),
        Failure::Leak(l) => panic!(
            "SPECIFICATION VIOLATED: {}\n  one state: {:#?}\n  reached by: {:#?}\n  the other: {:#?}\n  reached by: {:#?}",
            l.message, l.left.state, l.left.trace, l.right.state, l.right.trace
        ),
        Failure::Vacuous(message) => panic!(
            "VACUOUS: {message}. A check that compares nothing proves nothing: extend the world"
        ),
        Failure::TooManyStates(n) => {
            panic!("state space too large ({n} states): shrink the world or the depth")
        }
    }
}

/// Asserts that no property is vacuous: each one some world judged applied at least once.
///
/// # Panics
/// Naming every property whose premise never held. Intended for tests.
pub fn assert_applied<'a, K: 'a>(sightings: impl IntoIterator<Item = &'a Sighting<K>>) {
    let vacuous = never_applied(sightings);
    assert!(
        vacuous.is_empty(),
        "VACUOUS SPECIFICATION: these properties never applied in the explored world, so they were never checked:\n  {}\nTheir premise never held: the world is too small (add the inputs, starts or depth that reach it) or the property can never trigger (then it is wrong: tell the user). Never delete a property to get green.",
        vacuous.join("\n  ")
    );
}

/// Asserts that `property` IS reported vacuous by `worlds`: the vacuity check's teeth. A world
/// shrunk on purpose (an input left out) must make the properties about that input vacuous.
///
/// # Panics
/// If `property` applied, i.e. the vacuity check missed the shrunken world.
pub fn assert_vacuous<'a, K: 'a>(
    name: &str,
    property: &str,
    sightings: impl IntoIterator<Item = &'a Sighting<K>>,
) {
    let vacuous = never_applied(sightings);
    assert!(
        vacuous.iter().any(|v| v.starts_with(property)),
        "VACUITY CHECK TOO WEAK: in the shrunken world `{name}`, {property} still applied (never applied: {vacuous:?})"
    );
}

/// Asserts full outcome coverage (see [`coverage`]); `show` renders a trace for the message.
///
/// # Panics
/// Listing every missing, contradicted or unlisted outcome. Intended for tests.
pub fn assert_covered<I: Clone + Debug, K: Ord + Clone + Debug>(
    worlds: &[&Survey<I, Sighting<K>>],
    universe: &[K],
    ruled_out: impl Fn(&K) -> Option<&'static str>,
) {
    let found = coverage(worlds, universe, ruled_out);
    let mut problems = Vec::new();
    for k in &found.missing {
        problems.push(format!(
            "NOT REACHED: {k:?}. Neither reached in the world nor ruled out by the spec: extend the world, or, if it cannot happen by design, say why in the spec (with the user's approval)."
        ));
    }
    for (k, why, trace) in &found.contradicted {
        problems.push(format!(
            "RULED OUT BUT REACHED: {k:?} contradicts \"{why}\"\n    shortest trace: {trace:?}"
        ));
    }
    for k in &found.unlisted {
        problems.push(format!(
            "NOT IN THE LIST OF KINDS: {k:?} was reached, but the spec's lists of input and outcome kinds do not have it: add it."
        ));
    }
    assert!(
        problems.is_empty(),
        "OUTCOME COVERAGE:\n  {}",
        problems.join("\n  ")
    );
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
pub fn assert_caught<S: Debug, I: Debug>(name: &str, result: Result<Stats, Failure<S, I>>) {
    match result {
        Err(Failure::Violation(_) | Failure::Leak(_)) => {}
        Ok(stats) => panic!(
            "SPECIFICATION TOO WEAK: the broken implementation `{name}` passed every check ({} states). Add a property that rules it out.",
            stats.states
        ),
        Err(Failure::Vacuous(message)) => {
            panic!("the check compared nothing while checking `{name}`: {message}")
        }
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
            None => panic!("`{name}` was not caught by a property: {failure:?}"),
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

    /// What a counter step shows: the value it reaches, and two properties about it.
    #[expect(
        clippy::trivially_copy_pass_by_ref,
        reason = "signature required by `survey`"
    )]
    fn look(s: &u8, i: &u8) -> Result<Vec<Sighting<u8>>, String> {
        let after = s.saturating_add(*i);
        let mut seen = judged(&[
            (Verdict::when(after >= 2, after <= 4), "P1 small"),
            (Verdict::when(after >= 100, true), "P2 huge"),
        ])?;
        seen.push(Sighting::Reached(after));
        Ok(seen)
    }

    fn counted(max_depth: usize) -> Survey<u8, Sighting<u8>> {
        let bounds = Bounds {
            max_depth,
            max_states: 100,
        };
        assert_surveyed(survey(0_u8, &[1, 2], bounds, step, look))
    }

    #[test]
    fn a_survey_records_the_shortest_trace_to_each_label() {
        let seen = counted(1).seen;
        assert_eq!(
            seen.get(&Sighting::Reached(3)),
            Some(&vec![1, 2]),
            "0 -(+1)-> 1 -(+2)-> 3"
        );
        assert_eq!(
            seen.get(&Sighting::Reached(2)),
            Some(&vec![2]),
            "the shorter of [2] and [1, 1]"
        );
    }

    #[test]
    fn a_property_whose_premise_never_holds_is_vacuous() {
        let world = counted(1);
        assert_eq!(
            never_applied(world.seen.keys()),
            vec!["P2 huge"],
            "P2 never applied"
        );
        assert_vacuous("counter", "P2", world.seen.keys());
        assert_applied(
            world
                .seen
                .keys()
                .filter(|s| **s != Sighting::Judged("P2 huge")),
        );
        let violated = survey(0_u8, &[1, 2], BOUNDS, step, look);
        assert_caught_by("counter past 4", "P1", violated.map(|s| s.stats));
    }

    #[test]
    fn coverage_reports_missing_contradicted_and_unlisted_outcomes() {
        let world = counted(1); // reaches 1, 2, 3 and 4
        let ruled_out = |k: &u8| (*k == 4).then_some("X1 never four");
        let found = coverage(&[&world], &[1, 2, 3, 4, 5], ruled_out);
        assert_eq!(found.missing, vec![5], "5 is allowed and not reached");
        assert_eq!(
            found.contradicted,
            vec![(4, "X1 never four", vec![2, 2])],
            "4 is ruled out and reached"
        );
        assert_eq!(
            found.unlisted,
            Vec::<u8>::new(),
            "every reached value is listed"
        );
        let short = coverage(&[&world], &[1, 2, 3], |_| None);
        assert_eq!(short.unlisted, vec![4], "4 is reached but not listed");
        assert_covered(&[&world], &[1, 2, 3, 4], |_| None);
    }

    #[test]
    fn noninterference_that_compares_nothing_is_vacuous() {
        let probes = [1_u8];
        let all_apart = noninterference(&worlds(), &probes, |s| *s, |s, _| s.0, same);
        assert!(
            matches!(all_apart, Err(Failure::Vacuous(_))),
            "every state is its own group: nothing compared"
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
