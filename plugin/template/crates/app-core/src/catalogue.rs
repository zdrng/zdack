//! The catalogue: what the spec allows, for a human to read.
//!
//! ```text
//! cargo test --release -p app-core catalogue -- --nocapture
//! ```
//!
//! As in `server-core`: every kind of event with the shortest trace to each reaction it can come
//! to, the reactions the spec rules out (`X…`), and behaviour the spec allows that may not be
//! intended, as yes/no questions. Each question comes from a lens that looks at the whole world
//! for one kind of surprise:
//!
//! * **ignored** – a user action the screen offers (the "add" button is enabled, a todo shows as
//!   open to tick or done to untick, the text differs, no spinner runs) that changes nothing and asks for nothing, so the
//!   user is not told why nothing happened;
//! * **order** – two requests in flight whose expected answers, arriving in the other order,
//!   leave a different screen or different requests in flight.
//!
//! Every answer goes into `spec.rs` (with the user's approval): "not intended" becomes a
//! property, "intended" a note in `spec::INTENDED`. A note whose question no longer comes up
//! fails this test.

use crate::model::{ApiCall, ApiResult, Effect, Event, Model, Pending, RequestId, TodoItem};
use crate::model_check::{Case, all_cases, all_events, ruled_out};
use crate::spec::{self, Answer, Call, Input, Reaction};
use crate::update::update;
use crate::view::{ViewModel, view};
use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use domain::{Title, TodoId, Untrusted};
use testkit::{Bounds, Sighting, assert_surveyed, reachable, survey};

const BOUNDS: Bounds = Bounds {
    max_depth: 7,
    max_states: 300_000,
};

/// Whether the screen offered the action `e` on `m`: an enabled button, an open todo to tick or a
/// done one to untick whose status is not being changed, a text that differs from the one shown. Opening and refreshing are offered
/// unless the spinner shows that a load is running.
fn offered(m: &Model, e: &Event) -> bool {
    let screen = view(m);
    match e {
        Event::Started | Event::RefreshPressed => !screen.loading,
        Event::DraftChanged(raw) => match raw.clone().parse::<crate::model::Draft>() {
            Ok(draft) => draft.as_str() != screen.draft,
            Err(never) => match never {},
        },
        Event::SubmitPressed { .. } => screen.can_submit,
        Event::CompletePressed { id, .. } => screen
            .items
            .iter()
            .any(|i| i.id == *id && !i.done && !i.changing),
        Event::ReopenPressed { id, .. } => screen
            .items
            .iter()
            .any(|i| i.id == *id && i.done && !i.changing),
        Event::HttpDone { .. } => false,
    }
}

/// The ignored lens, on every transition: an offered action that came to nothing.
#[expect(clippy::unnecessary_wraps, reason = "signature required by `survey`")]
fn ignored(m: &Model, e: &Event) -> Result<Vec<Input>, String> {
    let (after, effects) = update(m.clone(), e);
    let nothing = Reaction::of(m, &after, &effects) == Reaction::Ignored;
    Ok(if nothing && offered(m, e) {
        vec![Input::of(e)]
    } else {
        vec![]
    })
}

/// One question for the human.
struct Question {
    /// Stable key, for `spec::INTENDED`.
    key: String,
    /// The question, in plain words.
    sentence: String,
    /// The shortest trace that shows it.
    trace: Vec<Event>,
    /// What else the human needs to see, if anything.
    detail: Option<String>,
}

fn questions() -> Vec<Question> {
    let world = assert_surveyed(survey(
        Model::default(),
        &all_events(),
        BOUNDS,
        |m, e| update(m.clone(), e).0,
        ignored,
    ));
    let mut asked: Vec<Question> = world
        .seen
        .into_iter()
        .map(|(input, trace)| Question {
            key: format!("ignored {}", noun(input)),
            sentence: format!(
                "{} can do nothing at all, although the screen offers it, and the user is not told why. Intended?",
                capitalized(noun(input))
            ),
            trace,
            detail: None,
        })
        .collect();
    asked.extend(order_questions());
    asked
}

/// The answer a request in flight expects, for each kind: every list the world's server can send
/// for a list load, `Created` for a create, `Completed` for a completion, `Reopened` for a reopen.
fn expected(kind: Pending) -> Vec<ApiResult> {
    match kind {
        Pending::List => vec![
            ApiResult::Todos(vec![]),
            ApiResult::Todos(vec![item(false)]),
            ApiResult::Todos(vec![item(true)]),
        ],
        Pending::Create => vec![ApiResult::Created],
        Pending::Complete(_) => vec![ApiResult::Completed],
        Pending::Reopen(_) => vec![ApiResult::Reopened],
    }
}

/// What the user sees, and what is still in flight.
fn outcome_of(m: &Model) -> (ViewModel, Vec<Pending>) {
    (view(m), m.pending.values().copied().collect())
}

/// The order lens: in every reachable state with two requests in flight, both expected answers in
/// both orders. A pair of kinds whose orders leave a different screen, or different requests in
/// flight, is a question.
fn order_questions() -> Vec<Question> {
    let bounds = Bounds {
        max_depth: 5,
        ..BOUNDS
    };
    let worlds = match reachable(Model::default(), &all_events(), bounds, |m, e| {
        update(m.clone(), e).0
    }) {
        Ok(worlds) => worlds,
        Err(failure) => panic!("the order lens's world: {failure:?}"),
    };
    let answered = |m: &Model, first: &Event, then: &Event| {
        outcome_of(&update(update(m.clone(), first).0, then).0)
    };
    let mut found: BTreeMap<(Call, Call), (Vec<Event>, String)> = BTreeMap::new();
    for world in &worlds {
        for (a, ka) in &world.state.pending {
            for (b, kb) in &world.state.pending {
                if a >= b {
                    continue;
                }
                for ra in expected(*ka) {
                    for rb in expected(*kb) {
                        let done_a = Event::HttpDone {
                            id: *a,
                            result: ra.clone(),
                        };
                        let done_b = Event::HttpDone { id: *b, result: rb };
                        let a_first = answered(&world.state, &done_a, &done_b);
                        let b_first = answered(&world.state, &done_b, &done_a);
                        if a_first == b_first {
                            continue;
                        }
                        let kinds = (call(*ka).min(call(*kb)), call(*ka).max(call(*kb)));
                        let mut trace = world.trace.clone();
                        trace.extend([done_a, done_b]);
                        let detail = format!(
                            "in this order: {}; in the other order: {}",
                            state(&a_first),
                            state(&b_first)
                        );
                        let shorter = found
                            .get(&kinds)
                            .is_none_or(|(known, _)| trace.len() < known.len());
                        if shorter {
                            found.insert(kinds, (trace, detail));
                        }
                    }
                }
            }
        }
    }
    found
        .into_iter()
        .map(|((a, b), (trace, detail))| Question {
            key: format!("order {}+{}", call_noun(a), call_noun(b)),
            sentence: format!(
                "When the answers to a {} and a {} that are both in flight arrive in the other order, the app ends up somewhere else (below). Intended?",
                call_noun(a),
                call_noun(b)
            ),
            trace,
            detail: Some(detail),
        })
        .collect()
}

fn item(done: bool) -> TodoItem {
    TodoItem {
        id: TodoId::from_raw(0),
        title: Untrusted::new("Buy milk".to_owned())
            .parse::<Title>()
            .unwrap(),
        done,
    }
}

const fn call(kind: Pending) -> Call {
    match kind {
        Pending::List => Call::List,
        Pending::Create => Call::Create,
        Pending::Complete(_) => Call::Complete,
        Pending::Reopen(_) => Call::Reopen,
    }
}

const fn call_noun(c: Call) -> &'static str {
    match c {
        Call::List => "list load",
        Call::Create => "create",
        Call::Complete => "completion",
        Call::Reopen => "reopen",
    }
}

const fn noun(input: Input) -> &'static str {
    match input {
        Input::Started => "opening the screen",
        Input::RefreshPressed => "refreshing",
        Input::DraftChanged => "typing",
        Input::SubmitPressed => "pressing add",
        Input::CompletePressed => "ticking a todo",
        Input::ReopenPressed => "unticking a todo",
        Input::Response(Answer::Todos) => "a list answer",
        Input::Response(Answer::Created) => "a created answer",
        Input::Response(Answer::Completed) => "a completed answer",
        Input::Response(Answer::Reopened) => "a reopened answer",
        Input::Response(Answer::Failed) => "a failure",
    }
}

/// "a, b or c".
fn either(kinds: &[&str]) -> String {
    match kinds.split_last() {
        Some((last, [])) => (*last).into(),
        Some((last, rest)) => format!("{} or {last}", rest.join(", ")),
        None => String::new(),
    }
}

fn capitalized(text: &str) -> String {
    let mut chars = text.chars();
    chars.next().map_or_else(String::new, |first| {
        first.to_uppercase().chain(chars).collect()
    })
}

const fn reaction(r: Reaction) -> &'static str {
    match r {
        Reaction::Ignored => "nothing",
        Reaction::Changed => "changes the screen",
        Reaction::Asks(Call::List) => "asks for the list",
        Reaction::Asks(Call::Create) => "asks for a create",
        Reaction::Asks(Call::Complete) => "asks for a completion",
        Reaction::Asks(Call::Reopen) => "asks for a reopen",
    }
}

fn items(list: &[TodoItem]) -> String {
    let shown: Vec<String> = list
        .iter()
        .map(|t| format!("#{} {}", t.id.get(), if t.done { "done" } else { "open" }))
        .collect();
    format!("[{}]", shown.join(", "))
}

fn screen(v: &ViewModel) -> String {
    let shown: Vec<String> = v
        .items
        .iter()
        .map(|i| format!("#{} {}", i.id.get(), if i.done { "done" } else { "open" }))
        .collect();
    let loading = if v.loading { " loading" } else { "" };
    let banner = v
        .banner
        .map(|b| format!(" banner {b:?}"))
        .unwrap_or_default();
    format!("[{}]{loading}{banner}", shown.join(", "))
}

fn state((screen_now, in_flight): &(ViewModel, Vec<Pending>)) -> String {
    let waiting: Vec<&str> = in_flight.iter().map(|p| call_noun(call(*p))).collect();
    if waiting.is_empty() {
        format!("the screen shows {}", screen(screen_now))
    } else {
        format!(
            "the screen shows {}, waiting for a {}",
            screen(screen_now),
            waiting.join(" and a ")
        )
    }
}

fn request(id: RequestId) -> String {
    format!("r{}", id.get())
}

fn show(e: &Event) -> String {
    match e {
        Event::Started => "opens".into(),
        Event::RefreshPressed => "refreshes".into(),
        Event::DraftChanged(raw) => match raw.clone().parse::<crate::model::Draft>() {
            Ok(draft) => format!("types {:?}", draft.as_str()),
            Err(never) => match never {},
        },
        Event::SubmitPressed { .. } => "presses add".into(),
        Event::CompletePressed { id, .. } => format!("ticks #{}", id.get()),
        Event::ReopenPressed { id, .. } => format!("unticks #{}", id.get()),
        Event::HttpDone { id, result } => {
            let what = match result {
                ApiResult::Todos(list) => format!("todos {}", items(list)),
                ApiResult::Created => "created".into(),
                ApiResult::Completed => "completed".into(),
                ApiResult::Reopened => "reopened".into(),
                ApiResult::Failed(f) => format!("failed {f:?}"),
            };
            format!("{} answered: {what}", request(*id))
        }
    }
}

fn shown(trace: &[Event]) -> String {
    trace.iter().map(show).collect::<Vec<_>>().join(" → ")
}

/// The requests in flight that a trace starts, numbered as the app numbers them (r0, r1, …).
fn effects_of(trace: &[Event]) -> Vec<String> {
    let mut m = Model::default();
    let mut started = Vec::new();
    for e in trace {
        let (next, effects) = update(m, e);
        for Effect::Http { id, call } in effects {
            let what = match call {
                ApiCall::ListTodos => "list",
                ApiCall::CreateTodo { .. } => "create",
                ApiCall::CompleteTodo { .. } => "complete",
                ApiCall::ReopenTodo { .. } => "reopen",
            };
            started.push(format!("{} = {what}", request(id)));
        }
        m = next;
    }
    started
}

/// The whole catalogue, as text.
fn catalogue() -> String {
    let world = assert_surveyed(survey(
        Model::default(),
        &all_events(),
        BOUNDS,
        |m, e| update(m.clone(), e).0,
        |m, e| crate::model_check::look(update, m, e),
    ));
    let mut out = vec![
        String::from("app-core: what each event can come to, with the shortest trace"),
        String::from("(rN = the app's request N)"),
    ];
    let mut ruled: BTreeMap<&'static str, BTreeMap<&str, Vec<&str>>> = BTreeMap::new();
    let mut last = "";
    for case in all_cases() {
        let (input, result) = (noun(case.0), reaction(case.1));
        if let Some(why) = ruled_out(&case) {
            ruled
                .entry(why)
                .or_default()
                .entry(input)
                .or_default()
                .push(result);
            continue;
        }
        let trace = world
            .seen
            .get(&Sighting::Reached::<Case>(case))
            .map_or_else(|| "NOT REACHED".into(), |t| shown(t));
        let label = if input == last { "" } else { input };
        out.push(format!("  {label:<19} {result:<22} {trace}"));
        last = input;
    }
    out.push("Ruled out by the spec (the model checker confirms each):".into());
    for (why, cases) in &ruled {
        let cases: Vec<String> = cases
            .iter()
            .map(|(input, results)| format!("{input} → {}", either(results)))
            .collect();
        out.push(format!("  {why}: {}", cases.join("; ")));
    }
    let all = questions();
    let open: Vec<&Question> = all
        .iter()
        .filter(|q| !spec::INTENDED.iter().any(|n| n.question == q.key))
        .collect();
    out.push(format!(
        "Questions: the spec allows these. Is each one intended? ({} open, {} answered in spec::INTENDED)",
        open.len(),
        all.len().saturating_sub(open.len())
    ));
    for (n, q) in open.iter().enumerate() {
        out.push(format!(
            "  Q{} [{}] {}",
            n.saturating_add(1),
            q.key,
            q.sentence
        ));
        out.push(format!("       {}", shown(&q.trace)));
        let requests = effects_of(&q.trace);
        if !requests.is_empty() {
            out.push(format!("       ({})", requests.join(", ")));
        }
        if let Some(detail) = &q.detail {
            out.push(format!("       {detail}"));
        }
    }
    out.join("\n")
}

#[test]
fn catalogue_lists_every_reaction_and_the_open_questions() {
    let text = catalogue();
    #[expect(clippy::print_stdout, reason = "the catalogue is for a human to read")]
    {
        println!("{text}");
    }
    assert!(
        !text.contains("NOT REACHED"),
        "every allowed reaction has a trace"
    );
    let keys: Vec<String> = questions().into_iter().map(|q| q.key).collect();
    for note in spec::INTENDED {
        assert!(
            keys.iter().any(|k| k == note.question),
            "stale note in spec::INTENDED: the question \"{}\" no longer comes up (the behaviour changed); remove the note with the user's approval",
            note.question
        );
    }
}
