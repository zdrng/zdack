//! The model check against a hostile program: after every step it may report any of the reports
//! below, or nothing, whatever was asked of it. It renames, drops, invents and reorders.

use crate::logic::update;
use crate::model::{Command, Effect, Event, Model, Report, RuleName};
use crate::spec::{self, Update};
use domain::{Observed, Untrusted};
use testkit::{
    Bounds, Failure, Sighting, Stats, assert_applied, assert_caught_by, assert_holds,
    assert_surveyed, explore, judged, survey,
};

const BOUNDS: Bounds = Bounds {
    max_depth: 5,
    max_states: 300_000,
};

fn rule_name(raw: &str) -> RuleName {
    Untrusted::new(raw.to_owned()).parse().unwrap()
}

fn all_events() -> Vec<Event> {
    let reports = [
        "",
        "ask mail",
        "ask web\nrefused mail",
        "rule net mail allow",
        "rule net mail deny",
        "rule net-2 mail allow\nask web",
        "rule net web allow\nrule net-2 mail allow",
        "rule net mail allow\nrule net-2 mail deny",
    ];
    let mut events: Vec<Event> = reports
        .iter()
        .map(|raw| {
            let message = Untrusted::new((*raw).to_owned());
            Event::Reported(Observed::<Report>::from_message(message).unwrap())
        })
        .collect();
    events.push(Event::Silent);
    for allowed in [true, false] {
        let name = rule_name("net");
        events.push(Event::Answered { allowed, name });
    }
    events.extend(["net", "net-2"].map(|raw| Event::Deleted(rule_name(raw))));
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
    assert!(stats.states > 100, "a world worth checking: {stats:?}");
}

#[test]
fn no_property_is_vacuous() {
    let world = assert_surveyed(survey(
        Model::default(),
        &all_events(),
        BOUNDS,
        |m, e| update(m.clone(), e).0,
        |m, e| judged::<()>(&spec::judge_step(update, m, e)),
    ));
    let seen: Vec<&Sighting<()>> = world.seen.keys().collect();
    assert_applied(seen);
}

/// Believes that a command did what it says: keeps showing the old report.
fn broken_believes_itself(m: Model, e: &Event) -> (Model, Vec<Effect>) {
    let known = m.known.clone();
    let (mut next, out) = update(m, e);
    if !out.is_empty() {
        next.known = known;
    }
    (next, out)
}

/// Shows the last report although the program went silent.
fn broken_ignores_silence(m: Model, e: &Event) -> (Model, Vec<Effect>) {
    if *e == Event::Silent {
        return (m, vec![]);
    }
    update(m, e)
}

/// Takes a renamed rule for the one it asked for.
fn broken_hides_drift(m: Model, e: &Event) -> (Model, Vec<Effect>) {
    let drift = m.drift.clone();
    let (mut next, out) = update(m, e);
    next.drift = drift;
    (next, out)
}

fn broken_never_checks(m: Model, e: &Event) -> (Model, Vec<Effect>) {
    let (next, mut out) = update(m, e);
    out.retain(|effect| *effect != Effect::Read);
    (next, out)
}

/// "Repairs" what the program reports, without being asked to.
fn broken_acts_alone(m: Model, e: &Event) -> (Model, Vec<Effect>) {
    let (next, mut out) = update(m, e);
    if matches!(e, Event::Reported(_)) {
        out = vec![
            Effect::Send(Command::Delete(rule_name("net-2"))),
            Effect::Read,
        ];
    }
    (next, out)
}

fn broken_does_nothing(m: Model, e: &Event) -> (Model, Vec<Effect>) {
    match e {
        Event::Answered { .. } | Event::Deleted(_) => (m, vec![]),
        Event::Reported(_) | Event::Silent => update(m, e),
    }
}

fn broken_drops_refusals(m: Model, e: &Event) -> (Model, Vec<Effect>) {
    let (mut next, out) = update(m, e);
    if let Event::Reported(report) = e
        && !report.get().refused.is_empty()
    {
        let quiet = Untrusted::new("ask web".to_owned());
        next.known = Observed::from_message(quiet).ok();
    }
    (next, out)
}

#[test]
fn spec_has_teeth() {
    let all: [(&str, Update, &str); 7] = [
        ("believes_itself", broken_believes_itself, "P1"),
        ("ignores_silence", broken_ignores_silence, "P1"),
        ("acts_alone", broken_acts_alone, "P2"),
        ("drops_refusals", broken_drops_refusals, "F1"),
        ("hides_drift", broken_hides_drift, "F2"),
        ("never_checks", broken_never_checks, "F3"),
        ("does_nothing", broken_does_nothing, "F4"),
    ];
    for (name, broken, by) in all {
        assert_caught_by(name, by, check_with(broken));
    }
}
