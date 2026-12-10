//! Exhaustive, bounded model checking of the app specification.
//!
//! The world: three drafts (empty, valid, whitespace), one todo, six request IDs, up to 7 steps deep, and
//! every kind of server answer – including stale, failed and mismatched ones.
//!
//! The spec itself is checked too: no property may be vacuous (each one applied at least once),
//! and every kind of event comes to every kind of reaction the spec does not rule out
//! (`spec::ruled_out`).

use crate::model::{
    ApiCall, ApiFailure, ApiResult, Effect, Event, Model, Pending, Remote, RequestId, TodoItem,
};
use crate::spec::{self, Input, Reaction, Update};
use crate::update::update;
use alloc::vec;
use alloc::vec::Vec;
use domain::{IdempotencyKey, Title, TodoId, Untrusted};
use testkit::{
    Bounds, Failure, Sighting, Stats, Survey, assert_applied, assert_caught, assert_caught_by,
    assert_covered, assert_holds, assert_surveyed, assert_vacuous, coverage, explore, judged,
    survey,
};

const BOUNDS: Bounds = Bounds {
    max_depth: 7,
    max_states: 300_000,
};
const KEY: IdempotencyKey = IdempotencyKey::from_raw(7);
const TODO: TodoId = TodoId::from_raw(0);

fn title(s: &str) -> Title {
    Untrusted::new(s.to_owned()).parse().unwrap()
}

fn item(done: bool) -> TodoItem {
    TodoItem {
        id: TODO,
        title: title("Buy milk"),
        done,
    }
}

pub(crate) fn all_events() -> Vec<Event> {
    let mut events = vec![
        Event::Started,
        Event::RefreshPressed,
        Event::DraftChanged(Untrusted::new(String::new())),
        Event::DraftChanged(Untrusted::new("Buy milk".into())),
        Event::DraftChanged(Untrusted::new("   ".into())),
        Event::SubmitPressed { key: KEY },
        Event::CompletePressed { id: TODO, key: KEY },
        Event::ReopenPressed { id: TODO, key: KEY },
    ];
    let results = [
        ApiResult::Todos(vec![]),
        ApiResult::Todos(vec![item(false)]),
        ApiResult::Todos(vec![item(true)]),
        ApiResult::Created,
        ApiResult::Completed,
        ApiResult::Reopened,
        ApiResult::Failed(ApiFailure::Network),
    ];
    for id in 0..6 {
        for result in &results {
            events.push(Event::HttpDone {
                id: RequestId::from_raw(id),
                result: result.clone(),
            });
        }
    }
    events
}

fn check_with(update: Update) -> Result<Stats, Failure<Model, Event>> {
    explore(
        Model::default(),
        &all_events(),
        BOUNDS,
        |m, e| update(m.clone(), e).0,
        |m, e| spec::check_step(update, m, e).map_err(Into::into),
    )
}

#[test]
fn every_reachable_state_satisfies_the_spec() {
    let stats = assert_holds(check_with(update));
    #[expect(
        clippy::print_stdout,
        reason = "shows the size of the explored state space"
    )]
    {
        println!(
            "OK: {} reachable states, {} transitions checked",
            stats.states, stats.transitions
        );
    }
}

// ───────────── The spec is not vacuous, and every reaction is reached ─────────────
// The same world as a survey: every property of every step is judged, and each transition
// records which properties applied and what its event came to, with the shortest trace.

/// What an event came to: the coverage check's combination of kinds.
pub(crate) type Case = (Input, Reaction);

/// Every combination of the kinds the spec names.
pub(crate) fn all_cases() -> Vec<Case> {
    Input::ALL
        .into_iter()
        .flat_map(|input| Reaction::ALL.map(|reaction| (input, reaction)))
        .collect()
}

/// The spec's `X…` statement that rules a combination out, if any.
#[expect(
    clippy::trivially_copy_pass_by_ref,
    reason = "signature required by `coverage`"
)]
pub(crate) const fn ruled_out(case: &Case) -> Option<&'static str> {
    spec::ruled_out(case.0, case.1)
}

/// What one event shows on `m`: every property of its step judged, and what it came to.
pub(crate) fn look(update: Update, m: &Model, e: &Event) -> Result<Vec<Sighting<Case>>, String> {
    let (after, effects) = update(m.clone(), e);
    let mut seen = judged(&spec::judge_step(m, e, &after, &effects))?;
    let reaction = Reaction::of(m, &after, &effects);
    seen.push(Sighting::Reached((Input::of(e), reaction)));
    Ok(seen)
}

fn survey_with(
    update: Update,
    events: &[Event],
) -> Result<Survey<Event, Sighting<Case>>, Failure<Model, Event>> {
    survey(
        Model::default(),
        events,
        BOUNDS,
        |m, e| update(m.clone(), e).0,
        |m, e| look(update, m, e),
    )
}

#[test]
fn no_property_is_vacuous() {
    let world = assert_surveyed(survey_with(update, &all_events()));
    assert_applied(world.seen.keys());
}

/// The vacuity check has teeth: in a world shrunk on purpose (nobody ticks a todo), every
/// property about completing is reported as never applied.
#[test]
fn vacuity_has_teeth() {
    let no_ticks: Vec<Event> = all_events()
        .into_iter()
        .filter(|e| !matches!(e, Event::CompletePressed { .. }))
        .collect();
    let world = assert_surveyed(survey_with(update, &no_ticks));
    assert_vacuous("no ticks", "F7", world.seen.keys());
    assert_vacuous("no ticks", "F8", world.seen.keys());
    assert_vacuous("no ticks", "U4", world.seen.keys());
}

#[test]
fn every_reaction_is_reached_or_ruled_out() {
    let world = assert_surveyed(survey_with(update, &all_events()));
    assert_covered(&[&world], &all_cases(), ruled_out);
}

/// Wider than X4 allows, inside the frame: ticking a todo that cannot be ticked still uses up a
/// request ID. U4 lets a tick change the counter (a real tick does), so every I/P/F/U property
/// holds; X4 says a tick that asks for nothing changes nothing.
fn broken_tick_burns_an_id(m: Model, e: &Event) -> (Model, Vec<Effect>) {
    let (mut m, effects) = update(m, e);
    if matches!(e, Event::CompletePressed { .. }) && effects.is_empty() {
        m.next_request = m.next_request.saturating_add(1);
    }
    (m, effects)
}

/// The coverage check has teeth: a world without refreshes misses every reaction to one, and an
/// implementation that reaches a ruled-out reaction contradicts its `X…`.
#[test]
fn coverage_has_teeth() {
    let no_refresh: Vec<Event> = all_events()
        .into_iter()
        .filter(|e| !matches!(e, Event::RefreshPressed))
        .collect();
    let world = assert_surveyed(survey_with(update, &no_refresh));
    let missing = coverage(&[&world], &all_cases(), ruled_out).missing;
    assert!(
        missing.contains(&(Input::RefreshPressed, Reaction::Asks(spec::Call::List))),
        "a refresh is never reached: {missing:?}"
    );
    let broken = assert_surveyed(survey_with(broken_tick_burns_an_id, &all_events()));
    let contradicted = coverage(&[&broken], &all_cases(), ruled_out).contradicted;
    assert!(
        contradicted.iter().any(|(case, why, _)| *case
            == (Input::CompletePressed, Reaction::Changed)
            && why.starts_with("X4")),
        "X4 contradicted: {contradicted:?}"
    );
}

// ───────────── The spec has teeth ─────────────

/// Ignores everything.
fn broken_noop(m: Model, _: &Event) -> (Model, Vec<Effect>) {
    (m, vec![])
}

/// Forgets that a create is already in flight.
fn broken_double_submit(mut m: Model, e: &Event) -> (Model, Vec<Effect>) {
    if matches!(e, Event::SubmitPressed { .. }) {
        m.pending.retain(|_, p| *p != Pending::Create);
    }
    update(m, e)
}

/// Sends a fixed title instead of what the user typed.
fn broken_wrong_title(m: Model, e: &Event) -> (Model, Vec<Effect>) {
    let (m, effects) = update(m, e);
    let effects = effects
        .into_iter()
        .map(|eff| match eff {
            Effect::Http {
                id,
                call: ApiCall::CreateTodo { key, .. },
            } => Effect::Http {
                id,
                call: ApiCall::CreateTodo {
                    title: title("x"),
                    key,
                },
            },
            other @ Effect::Http { .. } => other,
        })
        .collect();
    (m, effects)
}

/// Trusts every response, even ones nobody asked for.
fn broken_trusts_stale(mut m: Model, e: &Event) -> (Model, Vec<Effect>) {
    if let Event::HttpDone { id, .. } = e {
        m.pending.entry(*id).or_insert(Pending::List);
    }
    update(m, e)
}

#[test]
fn spec_has_teeth() {
    assert_caught("noop", check_with(broken_noop));
    assert_caught("double_submit", check_with(broken_double_submit));
    assert_caught("wrong_title", check_with(broken_wrong_title));
    assert_caught("trusts_stale", check_with(broken_trusts_stale));
    assert_caught_by(
        "reopen_marks_done: a confirmed reopen leaves the todo done",
        "F12",
        check_with(broken_reopen_marks_done),
    );
    assert_caught_by(
        "ticks_during_reopen: a completion starts while a reopen of the todo is in flight",
        "I2",
        check_with(broken_ticks_during_reopen),
    );
}

// ───────────── The frame has teeth ─────────────
// Each broken implementation below does what was asked and one thing more that the spec does not
// name. Every I, P and F property still holds; the event's frame property must catch it.

/// "Typing dismisses the error": typing also clears the banner.
fn broken_typing_dismisses_banner(m: Model, e: &Event) -> (Model, Vec<Effect>) {
    let (mut m, effects) = update(m, e);
    if matches!(e, Event::DraftChanged(_)) {
        m.banner = None;
    }
    (m, effects)
}

/// "Unticking dismisses the error": unticking a todo also clears the banner.
fn broken_untick_dismisses_banner(m: Model, e: &Event) -> (Model, Vec<Effect>) {
    let (mut m, effects) = update(m, e);
    if matches!(e, Event::ReopenPressed { .. }) {
        m.banner = None;
    }
    (m, effects)
}

/// Applies a confirmed reopen the wrong way round: the todo ends up done.
fn broken_reopen_marks_done(m: Model, e: &Event) -> (Model, Vec<Effect>) {
    let reopened = matches!(e, Event::HttpDone { id, result: ApiResult::Reopened }
        if matches!(m.pending.get(id), Some(Pending::Reopen(_))));
    let (mut m, effects) = update(m, e);
    if reopened {
        if let Remote::Loaded(items) = &mut m.todos {
            for t in items.iter_mut() {
                t.done = true;
            }
        }
    }
    (m, effects)
}

/// Guards a completion only against another completion: a tick while a reopen of the same todo is
/// in flight (the list was reloaded and shows it open) starts a completion too, and the two
/// answers race.
fn broken_ticks_during_reopen(m: Model, e: &Event) -> (Model, Vec<Effect>) {
    if let Event::CompletePressed { id, key } = e {
        let open = matches!(&m.todos, Remote::Loaded(items) if items.iter().any(|t| t.id == *id && !t.done));
        if open && !m.is_pending(Pending::Complete(*id)) && m.is_pending(Pending::Reopen(*id)) {
            if let Some((request, next)) = crate::update::issue_request(m.next_request) {
                let mut m = m;
                m.next_request = next;
                m.pending.insert(request, Pending::Complete(*id));
                let call = ApiCall::CompleteTodo { id: *id, key: *key };
                return (m, vec![Effect::Http { id: request, call }]);
            }
        }
    }
    update(m, e)
}

/// A double fetch: after a successful create, the list reload is asked for twice.
fn broken_reloads_twice(m: Model, e: &Event) -> (Model, Vec<Effect>) {
    let (m, effects) = update(m, e);
    let effects = effects
        .into_iter()
        .flat_map(|eff| match eff {
            Effect::Http {
                call: ApiCall::ListTodos,
                ..
            } if matches!(
                e,
                Event::HttpDone {
                    result: ApiResult::Created,
                    ..
                }
            ) =>
            {
                vec![eff.clone(), eff]
            }
            other @ Effect::Http { .. } => vec![other],
        })
        .collect();
    (m, effects)
}

#[test]
fn frame_has_teeth() {
    assert_caught_by(
        "typing_dismisses_banner: an unrelated model change",
        "U2",
        check_with(broken_typing_dismisses_banner),
    );
    assert_caught_by(
        "untick_dismisses_banner: an unrelated model change",
        "U9",
        check_with(broken_untick_dismisses_banner),
    );
    assert_caught_by(
        "reloads_twice: an extra effect",
        "U6",
        check_with(broken_reloads_twice),
    );
}

// ───────────── Boundaries the small world never reaches ─────────────

#[test]
fn request_counter_boundary() {
    let events = all_events();
    for next_request in [u64::MAX - 1, u64::MAX] {
        let m = Model {
            next_request,
            draft: Untrusted::new("Buy milk".to_owned()).parse().unwrap(),
            ..Model::default()
        };
        for e in &events {
            assert_eq!(
                spec::check_step(update, &m, e),
                Ok(()),
                "next_request = {next_request}, event = {e:?}"
            );
        }
    }
}

#[test]
fn draft_is_capped() {
    let huge = "x".repeat(crate::model::Draft::MAX_CHARS + 5);
    let (m, _) = update(Model::default(), &Event::DraftChanged(Untrusted::new(huge)));
    assert_eq!(
        m.draft.as_str().chars().count(),
        crate::model::Draft::MAX_CHARS,
        "draft not capped"
    );
}

#[test]
fn request_ids_round_trip() {
    for raw in [0, 1, u64::MAX] {
        assert_eq!(
            RequestId::from_raw(raw).get(),
            raw,
            "RequestId must not change its value"
        );
    }
}
