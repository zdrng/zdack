//! The evidence for what gate-core takes for granted about this program (`spec::ASSUMED`): one test
//! per `E…`, against the version it names, for every sequence of three actions.
#![expect(
    clippy::unwrap_used,
    reason = "a test file: a program that does not answer ends the test"
)]

use gate_core::spec::ASSUMED;
use gate_shell::Program;
use std::path::Path;

const APPS: [&str; 2] = ["mail", "web"];
const ACTIONS: [&str; 6] = [
    "connect mail",
    "connect web",
    "answer allow example.org",
    "answer deny example.org",
    "delete example.org",
    "delete example.org-2",
];

fn assumed_program(test: &str) -> Program {
    let assumed = ASSUMED.iter().find(|a| a.test == test).unwrap();
    let mut program = Program::start(Path::new(env!("CARGO_BIN_EXE_gatekeeper"))).unwrap();
    assert_eq!(
        program.ask("version").unwrap().trim(),
        format!("{} {}", assumed.program, assumed.version),
        "{} was tested against another version: test it again, then change the version",
        assumed.name
    );
    program
}

/// The verdicts of the rules the program lists for an app.
fn listed(program: &mut Program, app: &str) -> Vec<String> {
    let rules = program.ask("rules").unwrap();
    let of_app = rules.lines().filter(|l| l.split(' ').nth(2) == Some(app));
    of_app
        .filter_map(|l| l.split(' ').nth(3))
        .map(Into::into)
        .collect()
}

/// Every sequence of three actions, each on a fresh program that already has one rule.
fn sequences() -> impl Iterator<Item = Vec<&'static str>> {
    let start = ["connect mail", "answer allow example.org"];
    ACTIONS.into_iter().flat_map(move |a| {
        ACTIONS
            .into_iter()
            .flat_map(move |b| ACTIONS.map(|c| start.into_iter().chain([a, b, c]).collect()))
    })
}

#[test]
fn e1_rules_are_applied() {
    for sequence in sequences() {
        let mut p = assumed_program("e1_rules_are_applied");
        for action in &sequence {
            p.ask(action).unwrap();
            for app in APPS {
                let real = p.ask(&format!("probe {app}")).unwrap();
                let list = listed(&mut p, app);
                let says = list.first().map_or("ask", String::as_str);
                assert_eq!(real.trim(), says, "{app} in {sequence:?}, listed {list:?}");
            }
        }
    }
}

#[test]
fn e2_every_refusal_is_logged() {
    for sequence in sequences() {
        let mut p = assumed_program("e2_every_refusal_is_logged");
        let mut refused = 0_usize;
        for action in &sequence {
            let app = action.strip_prefix("connect ");
            let has_rule = app.is_some_and(|app| !listed(&mut p, app).is_empty());
            let answer = p.ask(action).unwrap();
            if app.is_some() && !has_rule && answer.trim() == "denied" {
                refused = refused.saturating_add(1);
            }
            let logged = p.ask("log").unwrap().lines().count();
            assert_eq!(logged, refused, "after {action} in {sequence:?}");
        }
    }
}
