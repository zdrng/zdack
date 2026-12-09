//! Exhaustive, bounded model checking of the app specification.
//!
//! The world: three drafts (empty, valid, whitespace), one todo, six request IDs, up to 7 steps deep, and
//! every kind of server answer – including stale, failed and mismatched ones.

use crate::model::{
    ApiCall, ApiFailure, ApiResult, Effect, Event, Model, Pending, RequestId, TodoItem,
};
use crate::spec::{self, Update};
use crate::update::update;
use alloc::vec;
use alloc::vec::Vec;
use domain::{IdempotencyKey, Title, TodoId, Untrusted};
use testkit::{Bounds, Failure, Stats, assert_caught, assert_holds, explore};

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

fn all_events() -> Vec<Event> {
    let mut events = vec![
        Event::Started,
        Event::RefreshPressed,
        Event::DraftChanged(Untrusted::new(String::new())),
        Event::DraftChanged(Untrusted::new("Buy milk".into())),
        Event::DraftChanged(Untrusted::new("   ".into())),
        Event::SubmitPressed { key: KEY },
        Event::CompletePressed { id: TODO, key: KEY },
    ];
    let results = [
        ApiResult::Todos(vec![]),
        ApiResult::Todos(vec![item(false)]),
        ApiResult::Todos(vec![item(true)]),
        ApiResult::Created,
        ApiResult::Completed,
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
