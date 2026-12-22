//! # THE SPECIFICATION (a program outside)
//!
//! Changing an approved item requires the user's explicit approval (enforced by the zdack hooks).
//!
//! The program is hostile here: in the model check it may report anything at any time, or stay
//! silent, whatever we asked for. What cannot be guaranteed against that is an `E…` in
//! [`ASSUMED`]: taken for granted and tested against the real program, never proven.

use crate::logic::view;
use crate::model::{Change, Effect, Event, Model};
use alloc::vec;
use alloc::vec::Vec;
use domain::{Assumed, Verdict, first_violated};

/// The shape of an `update` function, so that the spec can judge broken ones too.
pub type Update = fn(Model, &Event) -> (Model, Vec<Effect>);

/// What we take for granted about the program.
pub const ASSUMED: [Assumed; 2] = [
    Assumed {
        name: "E1 rules_are_applied",
        says: "The rules the program lists are the rules it applies to the next connection.",
        program: "gatekeeper",
        version: "1.0.0",
        test: "e1_rules_are_applied",
    },
    Assumed {
        name: "E2 every_refusal_is_logged",
        says: "Every connection the program refuses without a rule is in its log.",
        program: "gatekeeper",
        version: "1.0.0",
        test: "e2_every_refusal_is_logged",
    },
];

/// P1 – What is shown as fact is what the program reported last: after a command or a silence
/// the screen says that nothing is known, and never what we expect.
#[must_use]
pub fn shows_only_reports(before: &Model, event: &Event, after: &Model, out: &[Effect]) -> Verdict {
    let screen = view(after);
    let old = view(before);
    Verdict::of(match event {
        Event::Reported(report) => {
            screen.rules.as_ref() == Some(&report.get().rules)
                && screen.question == report.get().question
        }
        Event::Silent => screen.rules.is_none(),
        Event::Answered { .. } | Event::Deleted(_) => {
            if out.is_empty() {
                screen == old
            } else {
                screen.rules.is_none() && screen.question.is_none()
            }
        }
    })
}

/// P2 – A command is sent only when the user asks for it.
#[must_use]
pub fn commands_come_from_the_user(event: &Event, out: &[Effect]) -> Verdict {
    let sends = out.iter().any(|e| matches!(e, Effect::Send(_)));
    Verdict::when(
        sends,
        matches!(event, Event::Answered { .. } | Event::Deleted(_)),
    )
}

/// P3 – An app is shown as allowed or blocked only when every rule the program reported about it
/// says so. Without a rule it is shown as asked about first; with rules that contradict each
/// other, or while nothing is known, as unknown.
#[must_use]
pub fn apps_are_shown_as_their_rules_say(before: &Model, after: &Model) -> Verdict {
    let screen = view(after);
    let apps = [before, after]
        .into_iter()
        .filter_map(|m| m.known.as_ref())
        .flat_map(|known| {
            let report = known.get();
            let of_rules = report.rules.iter().map(|r| &r.app);
            of_rules.chain(&report.question).chain(&report.refused)
        });
    Verdict::every(apps.map(|app| {
        let expected = after
            .known
            .as_ref()
            .map_or(crate::model::Shown::Unknown, |known| {
                let says = |allowed| {
                    let mut rules = known.get().rules.iter();
                    rules.any(|r| r.app == *app && r.allowed == allowed)
                };
                match (says(true), says(false)) {
                    (true, true) => crate::model::Shown::Unknown,
                    (true, false) => crate::model::Shown::Allowed,
                    (false, true) => crate::model::Shown::Blocked,
                    (false, false) => crate::model::Shown::AsksFirst,
                }
            });
        screen.about(app) == expected
    }))
}

/// F1 – A refusal the program reports is on the screen.
#[must_use]
pub fn refusals_are_shown(event: &Event, after: &Model) -> Verdict {
    let Event::Reported(report) = event else {
        return Verdict::NotApplicable;
    };
    Verdict::when(
        !report.get().refused.is_empty(),
        view(after).refused == report.get().refused,
    )
}

/// F2 – When the program reports something else than we asked for, the screen says so, and it
/// keeps saying so.
#[must_use]
pub fn drift_is_shown(before: &Model, event: &Event, after: &Model) -> Verdict {
    let kept = after.drift.starts_with(&before.drift);
    let (Event::Reported(report), Some(asked)) = (event, &before.wanted) else {
        return Verdict::of(after.drift == before.drift);
    };
    let rules = &report.get().rules;
    let met = match asked.get() {
        Change::Exists(rule) => rules.iter().any(|r| r == rule),
        Change::Gone(name) => !rules.iter().any(|r| r.name == *name),
    };
    let new = view(after)
        .drift
        .last()
        .is_some_and(|d| d.asked == *asked && d.reported == *rules);
    Verdict::of(if met {
        after.drift == before.drift
    } else {
        kept && new && after.drift.len() > before.drift.len()
    })
}

/// F3 – Every command is followed by a question to the program: what is so now?
#[must_use]
pub fn commands_are_checked(out: &[Effect]) -> Verdict {
    Verdict::when(
        out.iter().any(|e| matches!(e, Effect::Send(_))),
        matches!(out, [Effect::Send(_), Effect::Read]),
    )
}

/// F4 – The user can answer the question on the screen, and delete every rule on it.
#[must_use]
pub fn the_user_can_act(before: &Model, event: &Event, after: &Model, out: &[Effect]) -> Verdict {
    let screen = view(before);
    let offered = match event {
        Event::Answered { .. } => screen.question.is_some(),
        Event::Deleted(name) => screen
            .rules
            .is_some_and(|r| r.iter().any(|r| r.name == *name)),
        Event::Reported(_) | Event::Silent => false,
    };
    Verdict::when(offered, !out.is_empty() && after.wanted.is_some())
}

/// Every property, judged for one step.
#[must_use]
pub fn judge_step(update: Update, before: &Model, event: &Event) -> Vec<(Verdict, &'static str)> {
    let (after, out) = update(before.clone(), event);
    let checks: [(Verdict, &'static str); 7] = [
        (
            shows_only_reports(before, event, &after, &out),
            "P1 shows_only_reports",
        ),
        (
            commands_come_from_the_user(event, &out),
            "P2 commands_come_from_the_user",
        ),
        (refusals_are_shown(event, &after), "F1 refusals_are_shown"),
        (drift_is_shown(before, event, &after), "F2 drift_is_shown"),
        (commands_are_checked(&out), "F3 commands_are_checked"),
        (
            the_user_can_act(before, event, &after, &out),
            "F4 the_user_can_act",
        ),
        (
            apps_are_shown_as_their_rules_say(before, &after),
            "P3 apps_are_shown_as_their_rules_say",
        ),
    ];
    vec![checks].into_iter().flatten().collect()
}

/// The first violated property of one step.
///
/// # Errors
/// Its name.
pub fn check_step(update: Update, before: &Model, event: &Event) -> Result<(), &'static str> {
    first_violated(&judge_step(update, before, event))
}
