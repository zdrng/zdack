//! The catalogue: what the spec allows, for a human to read.
//!
//! ```text
//! cargo test --release -p server-core catalogue -- --nocapture
//! ```
//!
//! Green checks show that the code meets the spec; they cannot show that the spec says what you
//! mean. This prints, from the model checker's own worlds:
//!
//! 1. every kind of request and query with the shortest trace to each outcome it can come to,
//!    and the outcomes the spec rules out (`X…`);
//! 2. behaviour the spec allows that may not be intended, as yes/no questions. They are not
//!    picked by hand: each comes from a lens that looks at every transition of the world
//!    (or every pair of requests) for one kind of surprise:
//!    * **after-end** – a request about a todo that has been deleted is accepted;
//!    * **key-reused** – a retry whose key was first used for a *different* request (found with a
//!      history variable: the world remembers what each key was first used for, whether or not the
//!      state does; in the template P12 refuses such a request, so this lens finds nothing);
//!    * **nothing-to-do** – a request is accepted, uses up its key, and changes nothing;
//!    * **one-way** – a part of the state that steps change in one direction only, never back;
//!    * **order** – two requests of two different requesters whose order changes the result.
//!
//! Every answer goes into `spec.rs` (with the user's approval): "not intended" becomes a
//! property (and the lens stops finding it), a flow to another user a `D…`, and "intended" a note
//! in `spec::INTENDED`, after which the question is listed as answered. A note whose question no
//! longer comes up fails this test: the behaviour changed, and the note is stale.

use crate::logic::{Claim, DecideError, Envelope, GuestCmd, Request, UserCmd, decide};
use crate::model::State;
use crate::model_check::{BOUNDS, Case, all_acts, all_envelopes, decided_by, surveyed};
use crate::read::{Query, QueryError};
use crate::spec::{self, Act, Answered, Asked, Came, Command};
use alloc::collections::{BTreeMap, BTreeSet};
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use domain::{IdempotencyKey, UserId};
use testkit::{Bounds, Sighting, assert_surveyed, reachable, survey};

/// A part of the state that a step can change, as the one-way lens tells them apart.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Part {
    /// Whether a todo is done.
    Done,
    /// Whether a todo exists.
    Todo,
    /// Whether an ID is on the deleted list.
    Deleted,
    /// Whether a requester's key is used.
    Key,
    /// The ID counter.
    NextId,
}

/// One kind of surprise a lens found.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Surprise {
    /// A request about a deleted todo came to this accepted outcome.
    AfterEnd(Command, Came),
    /// A retry whose key was first used for another request.
    KeyReused(Command),
    /// Accepted, key used up, nothing changed.
    NothingToDo(Command),
    /// A part went this way (`true`: set, appeared, grew; `false`: the way back).
    Moved(Part, bool),
}

/// The state with a history variable: what each requester's key was first used for.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Remembering {
    state: State,
    first_use: BTreeMap<(Option<UserId>, IdempotencyKey), Claim>,
}

fn remembering_step(w: &Remembering, act: &Act) -> Remembering {
    let Act::Request(env) = act else {
        return w.clone();
    };
    let (out, after) = decided_by(decide, &w.state, env);
    let mut first_use = w.first_use.clone();
    if out.is_ok() {
        first_use
            .entry((env.request.actor(), env.key))
            .or_insert_with(|| Claim::of(&env.request));
    }
    Remembering {
        state: after,
        first_use,
    }
}

/// The todo a request names, if any.
const fn target(request: &Request) -> Option<domain::TodoId> {
    match request {
        Request::User(
            _,
            UserCmd::Complete { id } | UserCmd::Reopen { id } | UserCmd::Delete { id },
        ) => Some(*id),
        Request::Guest(GuestCmd::Log { .. })
        | Request::User(_, UserCmd::Create { .. } | UserCmd::Log { .. }) => None,
    }
}

/// How each part changed from `before` to `after`.
fn moves(before: &State, after: &State) -> Vec<Surprise> {
    let mut found = Vec::new();
    let mut moved = |part, forward: bool, happened: bool| {
        if happened {
            found.push(Surprise::Moved(part, forward));
        }
    };
    let done = |s: &State, id| s.todo(id).map(|t| t.done);
    for id in before.todos.keys().chain(after.todos.keys()) {
        moved(
            Part::Done,
            true,
            done(before, *id) == Some(false) && done(after, *id) == Some(true),
        );
        moved(
            Part::Done,
            false,
            done(before, *id) == Some(true) && done(after, *id) == Some(false),
        );
        moved(
            Part::Todo,
            true,
            !before.todos.contains_key(id) && after.todos.contains_key(id),
        );
        moved(
            Part::Todo,
            false,
            before.todos.contains_key(id) && !after.todos.contains_key(id),
        );
    }
    for id in before.deleted.symmetric_difference(&after.deleted) {
        moved(Part::Deleted, after.deleted.contains(id), true);
    }
    let used = |s: &State| s.used_keys.keys().copied().collect::<BTreeSet<_>>();
    for key in used(before).symmetric_difference(&used(after)) {
        moved(Part::Key, after.used_keys.contains_key(key), true);
    }
    moved(Part::NextId, true, after.next_id > before.next_id);
    moved(Part::NextId, false, after.next_id < before.next_id);
    found
}

/// The lenses on one transition of the remembering world.
#[expect(clippy::unnecessary_wraps, reason = "signature required by `survey`")]
fn lenses(w: &Remembering, act: &Act) -> Result<Vec<Surprise>, String> {
    let Act::Request(env) = act else {
        return Ok(Vec::new());
    };
    let (out, after) = decided_by(decide, &w.state, env);
    let command = Command::of(&env.request);
    let came = Came::of(&w.state, env, &out);
    let mut found = moves(&w.state, &after);
    let first = w.first_use.get(&(env.request.actor(), env.key));
    let claim = Claim::of(&env.request);
    let other_request = first.is_some_and(|earlier| *earlier != claim);
    if came == Came::Retry && other_request {
        found.push(Surprise::KeyReused(command));
    }
    // A retry of the delete itself is plain idempotency, and a retry of another request with the
    // same key is the key-reused lens's.
    let ends_it = matches!(claim, Claim::User(_, UserCmd::Delete { .. }));
    let own_retry = came == Came::Retry && !other_request && ends_it;
    let accepted = !matches!(came, Came::Refused(_)) && !other_request && !own_retry;
    if accepted && target(&env.request).is_some_and(|id| w.state.deleted.contains(&id)) {
        found.push(Surprise::AfterEnd(command, came));
    }
    if came == Came::NothingToDo {
        found.push(Surprise::NothingToDo(command));
    }
    Ok(found)
}

/// The kinds that show one surprise, and the shortest trace among them.
type Group<'w> = (Vec<&'static str>, &'w Vec<Act>);

/// "a, b or c".
fn either(kinds: &[&str]) -> String {
    match kinds.split_last() {
        Some((last, [])) => (*last).into(),
        Some((last, rest)) => format!("{} or {last}", rest.join(", ")),
        None => String::new(),
    }
}

/// One question for the human.
struct Question {
    /// Stable key, for `spec::INTENDED`.
    key: String,
    /// The question, in plain words.
    sentence: String,
    /// The shortest trace that shows it.
    trace: Vec<Act>,
}

/// What the one-way lens does not ask, because a property already says it.
const fn stated(part: Part) -> Option<&'static str> {
    match part {
        Part::Deleted | Part::Todo => Some("P5"),
        Part::NextId => Some("P4"),
        Part::Done | Part::Key => None,
    }
}

fn questions() -> Vec<Question> {
    let start = Remembering {
        state: State::default(),
        first_use: BTreeMap::new(),
    };
    let world = assert_surveyed(survey(
        start,
        &all_acts(),
        Bounds {
            max_depth: 5,
            ..BOUNDS
        },
        remembering_step,
        lenses,
    ));
    // Kinds that show the same surprise are one question: (lens, outcome) → kinds, shortest trace.
    let mut grouped: BTreeMap<(&str, Option<Came>), Group<'_>> = BTreeMap::new();
    let mut asked = Vec::new();
    for (surprise, trace) in &world.seen {
        let (lens, came, command) = match *surprise {
            Surprise::AfterEnd(command, came) => ("after-end", Some(came), command),
            Surprise::KeyReused(command) => ("key-reused", None, command),
            Surprise::NothingToDo(command) => ("nothing-to-do", None, command),
            Surprise::Moved(part, true) => {
                let back = world.seen.contains_key(&Surprise::Moved(part, false));
                if !back && stated(part).is_none() {
                    asked.push(Question {
                        key: format!("one-way {part:?}"),
                        sentence: format!("{} Intended?", one_way(part)),
                        trace: trace.clone(),
                    });
                }
                continue;
            }
            Surprise::Moved(_, false) => continue,
        };
        let entry = grouped.entry((lens, came)).or_insert((Vec::new(), trace));
        entry.0.push(noun(command));
        if trace.len() < entry.1.len() {
            entry.1 = trace;
        }
    }
    for ((lens, came), (kinds, trace)) in grouped {
        let kinds = either(&kinds);
        let sentence = match (lens, came) {
            ("after-end", Some(came)) => format!(
                "A {kinds} of a todo that has since been deleted{}. Intended?",
                after_end(came)
            ),
            ("key-reused", _) => format!(
                "A {kinds} sent with a key its sender already used for a different request is taken as a retry of that request: accepted, and nothing happens. Intended?"
            ),
            _ => format!(
                "A {kinds} with nothing left to do is accepted, and uses up its key. Intended?"
            ),
        };
        let outcome = came
            .map(|c| format!(" → {}", outcome(c)))
            .unwrap_or_default();
        asked.push(Question {
            key: format!("{lens} {kinds}{outcome}"),
            sentence,
            trace: trace.clone(),
        });
    }
    asked.extend(order_questions());
    asked
}

/// The order lens: every pair of requests of two different requesters, sent in either order on
/// every state up to one step deep. A pair whose order changes what either is told is a question.
fn order_questions() -> Vec<Question> {
    let envelopes = all_envelopes();
    let bounds = Bounds {
        max_depth: 1,
        ..BOUNDS
    };
    let worlds = match reachable(State::default(), &envelopes, bounds, |s, env| {
        decided_by(decide, s, env).1
    }) {
        Ok(worlds) => worlds,
        Err(failure) => panic!("the order lens's world: {failure:?}"),
    };
    let both = |s: &State, first: &Envelope, then: &Envelope| {
        let (told_first, mid) = decided_by(decide, s, first);
        let (told_then, end) = decided_by(decide, &mid, then);
        (told_first, told_then, end)
    };
    let mut found: BTreeMap<(Command, Command), Vec<Act>> = BTreeMap::new();
    for world in &worlds {
        for a in &envelopes {
            for b in &envelopes {
                if a.request.actor() == b.request.actor() {
                    continue;
                }
                let (a_first, b_then, _) = both(&world.state, a, b);
                let (b_first, a_then, _) = both(&world.state, b, a);
                if a_first != a_then || b_then != b_first {
                    let kinds = (Command::of(&a.request), Command::of(&b.request));
                    found.entry(kinds).or_insert_with(|| {
                        let mut trace: Vec<Act> =
                            world.trace.iter().cloned().map(Act::Request).collect();
                        trace.extend([Act::Request(a.clone()), Act::Request(b.clone())]);
                        trace
                    });
                }
            }
        }
    }
    found
        .into_iter()
        .filter(|((a, b), _)| a <= b)
        .map(|((a, b), trace)| Question {
            key: format!("order {}+{}", noun(a), noun(b)),
            sentence: format!(
                "When two different requesters send a {} and a {} at the same time, which one arrives first changes what they are told. Intended?",
                noun(a),
                noun(b)
            ),
            trace,
        })
        .collect()
}

const fn after_end(came: Came) -> &'static str {
    match came {
        Came::Retry => {
            ", sent again with the key of the same earlier request for it (which succeeded), is accepted as a retry and told that success again, not refused as not found"
        }
        Came::Done => " is carried out",
        Came::NothingToDo => " is accepted with nothing to do",
        Came::Refused(_) => " is refused",
    }
}

const fn one_way(part: Part) -> &'static str {
    match part {
        Part::Done => "Once a todo is completed, nothing makes it open again.",
        Part::Key => {
            "Once a requester has used a key, it stays used for good: every later request of theirs with it is a retry (the same request, told the original outcome again) or refused as reused (another request), however much later."
        }
        Part::Todo => "A todo, once it exists, never disappears.",
        Part::Deleted => "A deleted ID never leaves the deleted list.",
        Part::NextId => "The ID counter only ever grows.",
    }
}

const fn noun(command: Command) -> &'static str {
    match command {
        Command::GuestLog => "guest log",
        Command::Create => "create",
        Command::Complete => "complete",
        Command::Reopen => "reopen",
        Command::Delete => "delete",
        Command::Log => "log",
    }
}

const fn outcome(came: Came) -> &'static str {
    match came {
        Came::Done => "done",
        Came::NothingToDo => "nothing to do",
        Came::Retry => "retry",
        Came::Refused(DecideError::NotFound) => "refused: not found",
        Came::Refused(DecideError::IdSpaceExhausted) => "refused: no ID left",
        Came::Refused(DecideError::KeyReused) => "refused: key reused",
    }
}

const fn asked(kind: Asked) -> &'static str {
    match kind {
        Asked::MyTodos => "list",
        Asked::Todo => "read one",
    }
}

const fn answered(kind: Answered) -> &'static str {
    match kind {
        Answered::Empty => "an empty list",
        Answered::Listed => "a list",
        Answered::Found => "the todo",
        Answered::Refused(QueryError::NotFound) => "not found",
    }
}

fn who(actor: Option<UserId>) -> String {
    actor.map_or_else(|| "guest".into(), |u| format!("u{}", u.get()))
}

fn show(act: &Act) -> String {
    match act {
        Act::Request(env) => {
            let what = match &env.request {
                Request::Guest(GuestCmd::Log { message })
                | Request::User(_, UserCmd::Log { message }) => format!("logs {message:?}"),
                Request::User(_, UserCmd::Create { .. }) => "creates".into(),
                Request::User(_, UserCmd::Complete { id }) => format!("completes #{}", id.get()),
                Request::User(_, UserCmd::Reopen { id }) => format!("reopens #{}", id.get()),
                Request::User(_, UserCmd::Delete { id }) => format!("deletes #{}", id.get()),
            };
            let key = env.key.get();
            format!("{} {what} [k{key}]", who(env.request.actor()))
        }
        Act::Query(q) => match q.query {
            Query::MyTodos => format!("{} lists", who(Some(q.reader.user()))),
            Query::Todo { id } => format!("{} reads #{}", who(Some(q.reader.user())), id.get()),
        },
    }
}

fn shown(trace: &[Act]) -> String {
    trace.iter().map(show).collect::<Vec<_>>().join(" → ")
}

/// The whole catalogue, as text.
fn catalogue() -> String {
    let [main, boundary] = surveyed(&all_acts());
    let mut out = vec![
        "server-core: what each request and query can come to, with the shortest trace".into(),
        "([kN] = idempotency key N; \"boundary\" = the boundary start: one ID left, and the guests have used k1 for \"ho\")".into(),
    ];
    let mut ruled: BTreeMap<&'static str, BTreeMap<&str, Vec<&str>>> = BTreeMap::new();
    let mut last = String::new();
    for case in Case::all() {
        let (kind, result) = match case {
            Case::Request(c, o) => (noun(c), outcome(o)),
            Case::Query(a, o) => (asked(a), answered(o)),
        };
        if let Some(why) = case.ruled_out() {
            ruled
                .entry(why)
                .or_default()
                .entry(kind)
                .or_default()
                .push(result);
            continue;
        }
        let reached = |world: &testkit::Survey<Act, Sighting<Case>>| {
            world.seen.get(&Sighting::Reached(case)).cloned()
        };
        let trace = match (reached(&main), reached(&boundary)) {
            (Some(trace), _) => shown(&trace),
            (None, Some(trace)) => format!("(boundary) {}", shown(&trace)),
            (None, None) => "NOT REACHED".into(),
        };
        let label = if kind == last { "" } else { kind };
        out.push(format!("  {label:<10} {result:<20} {trace}"));
        last = kind.into();
    }
    out.push("Ruled out by the spec (the model checker confirms each):".into());
    for (why, cases) in &ruled {
        let cases: Vec<String> = cases
            .iter()
            .map(|(kind, results)| format!("{kind} → {}", either(results)))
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
    }
    out.join("\n")
}

#[test]
fn catalogue_lists_every_outcome_and_the_open_questions() {
    let text = catalogue();
    #[expect(clippy::print_stdout, reason = "the catalogue is for a human to read")]
    {
        println!("{text}");
    }
    assert!(
        !text.contains("NOT REACHED"),
        "every allowed outcome has a trace"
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
