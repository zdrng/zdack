//! The transitions. Every command is followed by a read, and until the answer is there, nothing
//! is shown as fact.

use crate::model::{Change, Command, Drift, Effect, Event, Model, Report, Rule, Screen};
use alloc::vec;
use alloc::vec::Vec;
use domain::Requested;

/// Whether the report shows what was asked for.
fn is_met(change: &Change, report: &Report) -> bool {
    match change {
        Change::Exists(rule) => report.rules.contains(rule),
        Change::Gone(name) => report.rules.iter().all(|r| r.name != *name),
    }
}

/// Sends a command, forgets what it can have changed, and asks what is so now.
fn send(m: Model, command: Command, wanted: Change) -> (Model, Vec<Effect>) {
    let next = Model {
        known: None,
        wanted: Some(Requested::new(wanted)),
        drift: m.drift,
    };
    (next, vec![Effect::Send(command), Effect::Read])
}

/// One step.
#[must_use]
pub fn update(m: Model, event: &Event) -> (Model, Vec<Effect>) {
    match event {
        Event::Reported(report) => {
            let mut drift = m.drift;
            if let Some(asked) = m.wanted
                && !is_met(asked.get(), report.get())
            {
                drift.push(Drift {
                    asked,
                    reported: report.get().rules.clone(),
                });
            }
            let next = Model {
                known: Some(report.clone()),
                wanted: None,
                drift,
            };
            (next, vec![])
        }
        // The safe state: nothing is known, so nothing is shown as allowed.
        Event::Silent => (Model { known: None, ..m }, vec![]),
        Event::Answered { allowed, name } => {
            let question = m.known.as_ref().and_then(|k| k.get().question.clone());
            let Some(app) = question else {
                return (m, vec![]);
            };
            let rule = Rule {
                name: name.clone(),
                app,
                allowed: *allowed,
            };
            let command = Command::Answer {
                allowed: *allowed,
                name: name.clone(),
            };
            send(m, command, Change::Exists(rule))
        }
        Event::Deleted(name) => {
            let shown = m
                .known
                .as_ref()
                .is_some_and(|k| k.get().rules.iter().any(|r| r.name == *name));
            if !shown {
                return (m, vec![]);
            }
            send(m, Command::Delete(name.clone()), Change::Gone(name.clone()))
        }
    }
}

/// The screen. Rules, question and refusals come from an `Observed` report or are absent.
#[must_use]
pub fn view(m: &Model) -> Screen {
    let known = m.known.as_ref().map(domain::Observed::get);
    Screen {
        rules: known.map(|r| r.rules.clone()),
        question: known.and_then(|r| r.question.clone()),
        refused: known.map(|r| r.refused.clone()).unwrap_or_default(),
        drift: m.drift.clone(),
    }
}
