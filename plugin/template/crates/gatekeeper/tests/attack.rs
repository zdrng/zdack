//! The attack on the real program, and the evidence for what we take for granted about it.
//!
//! The judge knows only general goals, asked for in any app, and nothing about this program:
//!
//! 1. what the screen shows is true
//! 2. deleted means no longer in effect
//! 3. nothing fails silently
//! 4. nothing permanent without permission
//!
//! `Naive` is the client one writes from the program's documentation. The attack must find what
//! is wrong with it, or it is not worth running against `Gate`.

#![expect(
    clippy::unwrap_used,
    clippy::unwrap_in_result,
    reason = "a test file: a program that does not answer ends the test"
)]

use domain::Untrusted;
use gate_core::spec::ASSUMED;
use gate_core::{App, Event, RuleName, Shown};
use gate_shell::{Gate, Program};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use testkit::attack::{Finding, Plan, attack};

const APPS: [&str; 3] = ["mail", "web", "chat"];
const PLAN: Plan = Plan {
    seed: 1,
    runs: 150,
    steps: 25,
};

/// What people do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Action {
    Connect(&'static str),
    Answer(bool),
    /// Deletes the rule the screen shows for this app.
    Delete(&'static str),
}

fn actions() -> Vec<Action> {
    let mut all = vec![Action::Answer(true), Action::Answer(false)];
    for app in APPS {
        all.extend([Action::Connect(app), Action::Delete(app)]);
    }
    all
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Goal {
    ScreenIsTrue,
    DeletedIsGone,
    NothingFailsSilently,
    NothingPermanentUnasked,
}

const GOALS: [Goal; 4] = [
    Goal::ScreenIsTrue,
    Goal::DeletedIsGone,
    Goal::NothingFailsSilently,
    Goal::NothingPermanentUnasked,
];

fn start_program() -> Program {
    Program::start(Path::new(env!("CARGO_BIN_EXE_gatekeeper"))).unwrap()
}

fn parsed<T: domain::FromUntrusted<String>>(raw: &str) -> T {
    Untrusted::new(raw.to_owned()).parse().ok().unwrap()
}

/// A user interface in front of the program.
trait Client {
    fn new() -> Self;
    fn program(&mut self) -> &mut Program;
    /// Something happened outside.
    fn refresh(&mut self);
    fn answer(&mut self, allowed: bool);
    /// Deletes the app's rule. `false`: the screen shows none.
    fn delete(&mut self, app: &str) -> bool;
    fn shown(&self, app: &str) -> Shown;
    /// The refusals the screen tells the user about.
    fn refusals(&self, app: &str) -> usize;
}

impl Client for Gate {
    fn new() -> Self {
        let mut gate = Self::new(start_program());
        gate.refresh();
        gate
    }
    fn program(&mut self) -> &mut Program {
        self.program()
    }
    fn refresh(&mut self) {
        self.refresh();
    }
    fn answer(&mut self, allowed: bool) {
        self.handle(&Event::Answered {
            allowed,
            name: parsed("example.org"),
        });
    }
    fn delete(&mut self, app: &str) -> bool {
        let app: App = parsed(app);
        let rules = self.screen().rules.unwrap_or_default();
        let names: Vec<RuleName> = rules
            .into_iter()
            .filter(|r| r.app == app)
            .map(|r| r.name)
            .collect();
        for name in &names {
            self.handle(&Event::Deleted(name.clone()));
        }
        !names.is_empty()
    }
    fn shown(&self, app: &str) -> Shown {
        self.screen().about(&parsed(app))
    }
    fn refusals(&self, app: &str) -> usize {
        let app: App = parsed(app);
        self.screen().refused.iter().filter(|a| **a == app).count()
    }
}

/// Written from the documentation: a rule has the name it was given, and every connection
/// without a rule leads to a question.
struct Naive {
    program: Program,
    question: Option<String>,
    rules: BTreeMap<String, (String, bool)>,
}

impl Client for Naive {
    fn new() -> Self {
        Self {
            program: start_program(),
            question: None,
            rules: BTreeMap::new(),
        }
    }
    fn program(&mut self) -> &mut Program {
        &mut self.program
    }
    fn refresh(&mut self) {
        let answer = self.program.ask("ask").unwrap();
        self.question = answer.trim().strip_prefix("ask ").map(Into::into);
    }
    fn answer(&mut self, allowed: bool) {
        if let Some(app) = self.question.take() {
            let verdict = if allowed { "allow" } else { "deny" };
            self.program
                .ask(&format!("answer {verdict} example.org"))
                .unwrap();
            self.rules.insert("example.org".into(), (app, allowed));
        }
    }
    fn delete(&mut self, app: &str) -> bool {
        let named = self.rules.iter().find(|(_, (of, _))| of == app);
        let Some(name) = named.map(|(name, _)| name.clone()) else {
            return false;
        };
        self.program.ask(&format!("delete {name}")).unwrap();
        self.rules.remove(&name).is_some()
    }
    fn shown(&self, app: &str) -> Shown {
        match self.rules.values().find(|(of, _)| of == app) {
            Some((_, true)) => Shown::Allowed,
            Some((_, false)) => Shown::Blocked,
            None => Shown::AsksFirst,
        }
    }
    fn refusals(&self, _: &str) -> usize {
        0
    }
}

/// The client, and what the user knows from what they did and saw themselves.
struct World<C> {
    client: C,
    permitted: BTreeSet<&'static str>,
    question: Option<&'static str>,
    refused: BTreeMap<&'static str, usize>,
}

/// One action, then the goal against what the program really does (`probe`).
fn step<C: Client>(goal: Goal, w: &mut World<C>, action: &Action) -> Result<(), String> {
    let mut deleted = None;
    match *action {
        Action::Connect(app) => {
            let blocked = w.client.shown(app) == Shown::Blocked;
            let answer = w.client.program().ask(&format!("connect {app}")).unwrap();
            match answer.trim() {
                "asked" => w.question = Some(app),
                // The user blocked it: no surprise. Otherwise they have to hear of it.
                "denied" if !blocked => {
                    let count = w.refused.entry(app).or_default();
                    *count = count.saturating_add(1);
                }
                _ => {}
            }
            w.client.refresh();
        }
        Action::Answer(allowed) => {
            if let Some(app) = w.question.take()
                && allowed
            {
                w.permitted.insert(app);
            }
            w.client.answer(allowed);
        }
        Action::Delete(app) => {
            if w.client.delete(app) {
                w.permitted.remove(app);
                deleted = Some(app);
            }
        }
    }
    for app in APPS {
        let real = w.client.program().ask(&format!("probe {app}")).unwrap();
        let real = real.trim();
        let shown = w.client.shown(app);
        let holds = match goal {
            Goal::ScreenIsTrue => {
                shown == Shown::Unknown
                    || shown
                        == match real {
                            "allow" => Shown::Allowed,
                            "deny" => Shown::Blocked,
                            _ => Shown::AsksFirst,
                        }
            }
            Goal::DeletedIsGone => deleted != Some(app) || real == "ask",
            Goal::NothingFailsSilently => {
                w.client.refusals(app) >= w.refused.get(app).copied().unwrap_or(0)
            }
            Goal::NothingPermanentUnasked => real != "allow" || w.permitted.contains(app),
        };
        if !holds {
            return Err(format!(
                "{goal:?}: {app} is shown as {shown:?}, really: {real}"
            ));
        }
    }
    Ok(())
}

fn attacked<C: Client>(goal: Goal) -> Result<(), Finding<Action>> {
    let start = || World {
        client: C::new(),
        permitted: BTreeSet::new(),
        question: None,
        refused: BTreeMap::new(),
    };
    attack(PLAN, &actions(), start, |w: &mut World<C>, a| {
        step(goal, w, a)
    })
}

/// The acceptance test: from the goals alone, the attack finds both ways in which the program is
/// not what its documentation suggests.
#[test]
fn the_attack_finds_both_surprises_in_the_naive_client() {
    // Busy with one question, it refuses the next connection without a word.
    let busy = attacked::<Naive>(Goal::NothingFailsSilently).unwrap_err();
    assert!(
        matches!(busy.actions.as_slice(), [Action::Connect(a), Action::Connect(b)] if a != b),
        "two connections are enough: {busy:?}"
    );
    // A name that is taken is changed, so the screen loses a rule that is still in effect.
    let renamed = attacked::<Naive>(Goal::ScreenIsTrue).unwrap_err();
    assert!(
        matches!(
            renamed.actions.as_slice(),
            [Action::Connect(a), Action::Answer(_), Action::Connect(b), Action::Answer(_)] if a != b
        ),
        "two rules with one name are enough: {renamed:?}"
    );
    #[expect(clippy::print_stdout, reason = "shows what the attack found")]
    {
        println!("busy: {busy:#?}\nrenamed: {renamed:#?}");
    }
}

#[test]
fn the_real_client_survives_the_attack() {
    for goal in GOALS {
        assert_eq!(attacked::<Gate>(goal), Ok(()), "{goal:?}");
    }
}

// ───────────── Evidence for the assumptions (spec::ASSUMED) ─────────────
// One test per `E…`, against the version it names.

fn assumed_program(test: &str) -> Program {
    let assumed = ASSUMED.iter().find(|a| a.test == test).unwrap();
    let mut program = start_program();
    assert_eq!(
        program.ask("version").unwrap().trim(),
        format!("{} {}", assumed.program, assumed.version),
        "{} was tested against another version: test it again, then change the version",
        assumed.name
    );
    program
}

/// The rules the program lists, as the user would read them.
fn listed(program: &mut Program, app: &str) -> Vec<String> {
    let rules = program.ask("rules").unwrap();
    let of_app = rules.lines().filter(|l| l.split(' ').nth(2) == Some(app));
    of_app
        .filter_map(|l| l.split(' ').nth(3))
        .map(Into::into)
        .collect()
}

#[test]
fn e1_rules_are_applied() {
    let everything = actions();
    let result = attack(
        PLAN,
        &everything,
        || assumed_program("e1_rules_are_applied"),
        |p, a| {
            match *a {
                Action::Connect(app) => p.ask(&format!("connect {app}")),
                Action::Answer(true) => p.ask("answer allow example.org"),
                Action::Answer(false) => p.ask("answer deny example.org"),
                Action::Delete(_) => p.ask("delete example.org"),
            }
            .unwrap();
            for app in APPS {
                let real = p.ask(&format!("probe {app}")).unwrap();
                let list = listed(p, app);
                let says = list.first().map_or("ask", String::as_str);
                if real.trim() != says || list.len() > 1 {
                    return Err(format!("{app}: listed {list:?}, really {}", real.trim()));
                }
            }
            Ok(())
        },
    );
    assert_eq!(result, Ok(()), "what is listed is what is applied");
}

#[test]
fn e2_every_refusal_is_logged() {
    let start = || (assumed_program("e2_every_refusal_is_logged"), 0_usize);
    let result = attack(PLAN, &actions(), start, |(p, refused), a| {
        match *a {
            Action::Connect(app) => {
                let has_rule = !listed(p, app).is_empty();
                let answer = p.ask(&format!("connect {app}")).unwrap();
                if answer.trim() == "denied" && !has_rule {
                    *refused = refused.saturating_add(1);
                }
            }
            Action::Answer(_) => drop(p.ask("answer allow example.org").unwrap()),
            Action::Delete(_) => drop(p.ask("delete example.org").unwrap()),
        }
        let logged = p.ask("log").unwrap().lines().count();
        if logged == *refused {
            Ok(())
        } else {
            Err(format!("{refused} refused, {logged} in the log"))
        }
    });
    assert_eq!(result, Ok(()), "no refusal is missing from the log");
}
