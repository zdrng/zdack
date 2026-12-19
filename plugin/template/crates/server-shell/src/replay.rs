//! `server-shell replay <log> [--from <journal>] [--emit-test <line>]`
//! (`references/operations.md`, sections 6 and 7).
//!
//! Reads a request log line by line, in order:
//! 1. **The build.** Every line's `git_sha` must be this binary's. A line of another build is
//!    refused, with the `git checkout` to run: only the same core decides the same way.
//! 2. **The input.** A line the core decided or answered is read back through the border's
//!    parsers (`wire.rs`), the same functions an HTTP request goes through.
//! 3. **The core.** It is rerun on a [`Rerun`] through `Ledger::transact`, `Tx::decide` and
//!    `Tx::commit`, as in production; a line logged as not persisted is rerun with a failing
//!    record write, as it happened (nothing changes). A line refused at the border is counted; it holds nothing to
//!    replay.
//! 4. **The outcome.** The rerun outcome, written down as the log writes it, must equal the
//!    logged one. The first line where it does not stops the replay: its number, the logged and
//!    the replayed outcome, and a non-zero exit code.
//!
//! The state starts empty, for a log that starts with the service's first request. With
//! `--from <journal>` it starts from that journal, restored as at startup: for a log that begins
//! where the journal ended (a rotated log, with a copy of the journal taken when it began).
//!
//! `--emit-test <line>` replays up to that line and prints a core test for it instead
//! (`server-core/src/incident.rs`).

use crate::journal;
use crate::log::{CommandOutcome, Line, Logged, QueryInput, QueryOutcome, Sha};
use crate::wire::{Reject, StoredEvent, key_text};
use domain::{IdempotencyKey, UserId};
use serde::Serialize;
use server_core::{Claim, DecideError, Entry, EventKind, GuestCmd, Ledger, Query, Rerun, UserCmd};
use std::fmt;
use std::fs::File;
use std::io::{self, BufRead, BufReader};
use std::path::Path;

/// How many lines a replay read, by kind.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Counts {
    pub(crate) commands: usize,
    pub(crate) queries: usize,
    pub(crate) refused: usize,
}

/// How a replay ends.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Report {
    /// Every line replayed as logged.
    Replayed(Counts),
    /// The core test for the line `--emit-test` named.
    Test(String),
}

/// Why a replay stopped. Line numbers count from 1, like an editor's.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum ReplayError {
    /// The line is not a request-log line of this format, or its input does not parse.
    Unreadable { line: usize, why: String },
    /// The line was written by another build.
    OtherBuild {
        line: usize,
        logged: String,
        binary: String,
    },
    /// The core decides the line differently than logged.
    Differs {
        line: usize,
        logged: String,
        replayed: String,
    },
    /// `--emit-test` named a line the log does not have.
    NoSuchLine { line: usize },
    /// `--emit-test` named a line refused at the border.
    NothingReachedTheCore { line: usize },
}

impl fmt::Display for ReplayError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unreadable { line, why } => {
                write!(
                    f,
                    "line {line}: not a request-log line of this build: {why}"
                )
            }
            Self::OtherBuild {
                line,
                logged,
                binary,
            } => write!(
                f,
                "line {line} was logged by build {logged}, this binary is {binary}. Only the same \
                 core decides the same way: run `git checkout {logged}`, build with \
                 `GIT_SHA={logged} cargo build --release -p server-shell`, and replay with that \
                 binary."
            ),
            Self::Differs {
                line,
                logged,
                replayed,
            } => write!(
                f,
                "line {line}: the core decides differently than logged\n  logged:   {logged}\n  \
                 replayed: {replayed}\nFor a core test of it: server-shell replay <log> \
                 --emit-test {line}"
            ),
            Self::NoSuchLine { line } => write!(f, "the log has no line {line}"),
            Self::NothingReachedTheCore { line } => write!(
                f,
                "line {line} was refused at the border: nothing reached the core, nothing to test"
            ),
        }
    }
}

/// Where a replay starts: a ledger, and the accepted requests that built it.
pub(crate) type Start = (Ledger, Vec<Entry>);

/// The empty start, for a log that begins with the service's first request.
pub(crate) fn empty() -> Start {
    (Ledger::default(), Vec::new())
}

/// The start from a journal file, restored as at startup (read only).
pub(crate) fn from_journal(path: &Path) -> io::Result<Start> {
    journal::restore(BufReader::new(File::open(path)?))
}

/// Replays `log` from `start` with the core of build `sha`; with `emit_test`, up to that line,
/// and prints a core test for it.
///
/// # Errors
/// The first line that does not replay, and why.
pub(crate) fn replay(
    log: impl BufRead,
    start: Start,
    sha: &str,
    emit_test: Option<usize>,
) -> Result<Report, ReplayError> {
    let (ledger, journal) = start;
    let mut replayer = Replayer {
        rerun: ledger.rerun(),
        history: journal.into_iter().map(|e| (e.key, e.claim)).collect(),
        counts: Counts::default(),
    };
    for (index, text) in log.lines().enumerate() {
        let line = index.saturating_add(1);
        let text = text.map_err(|e| ReplayError::Unreadable {
            line,
            why: e.to_string(),
        })?;
        let record = read(line, &text, sha)?;
        if emit_test == Some(line) {
            return emit(sha, line, &replayer.history, record).map(Report::Test);
        }
        replayer.step(line, record)?;
    }
    match emit_test {
        Some(line) => Err(ReplayError::NoSuchLine { line }),
        None => Ok(Report::Replayed(replayer.counts)),
    }
}

/// A record write that failed, as a line logged `not_persisted` says.
#[derive(Debug)]
struct NotPersisted;

struct Replayer {
    rerun: Rerun,
    /// The accepted requests so far: what an incident test rebuilds its state from.
    history: Vec<(IdempotencyKey, Claim)>,
    counts: Counts,
}

impl Replayer {
    fn step(&mut self, line: usize, record: Logged) -> Result<(), ReplayError> {
        match record {
            Logged::Command { input, outcome } => {
                let (key, claim) = input.parse().map_err(|r| unreadable(line, r))?;
                let written = outcome != CommandOutcome::NotPersisted;
                let committed = self.rerun.command(key, &claim, |_record| {
                    if written { Ok(()) } else { Err(NotPersisted) }
                });
                let replayed = CommandOutcome::of(&committed);
                same(line, &outcome, &replayed)?;
                if replayed.changed() {
                    self.history.push((key, claim));
                }
                self.counts.commands = self.counts.commands.saturating_add(1);
            }
            Logged::Query { input, outcome } => {
                let (reader, query) = input.parse();
                let replayed = QueryOutcome::of(&self.rerun.query(reader, query));
                same(line, &outcome, &replayed)?;
                self.counts.queries = self.counts.queries.saturating_add(1);
            }
            Logged::Refused { .. } => self.counts.refused = self.counts.refused.saturating_add(1),
        }
        Ok(())
    }
}

/// The line's record, after its build was checked.
fn read(line: usize, text: &str, sha: &str) -> Result<Logged, ReplayError> {
    // A log line is one JSON document on one line: serde's "line 1" would only confuse.
    let unreadable = |e: serde_json::Error| ReplayError::Unreadable {
        line,
        why: e.to_string().replace(" at line 1 column ", " at column "),
    };
    let Sha { git_sha } = serde_json::from_str(text).map_err(unreadable)?;
    if git_sha != sha {
        return Err(ReplayError::OtherBuild {
            line,
            logged: git_sha,
            binary: sha.to_owned(),
        });
    }
    let parsed: Line = serde_json::from_str(text).map_err(unreadable)?;
    Ok(parsed.record)
}

fn unreadable(line: usize, reject: Reject) -> ReplayError {
    ReplayError::Unreadable {
        line,
        why: format!("its input is refused by the border ({})", reject.name()),
    }
}

fn same<T: PartialEq + Serialize>(
    line: usize,
    logged: &T,
    replayed: &T,
) -> Result<(), ReplayError> {
    if logged == replayed {
        Ok(())
    } else {
        Err(ReplayError::Differs {
            line,
            logged: json(logged),
            replayed: json(replayed),
        })
    }
}

fn json<T: Serialize>(value: &T) -> String {
    serde_json::to_string(value).unwrap_or_else(|e| e.to_string())
}

// ─────────────── --emit-test: a log line as a core test ───────────────
// Rendered from the parsed values (the same parsers as replay), with the helpers of
// `server-core/src/incident.rs`. The exhaustive matches make a new command, event or query a
// compile error here until it can be rendered.

fn emit(
    sha: &str,
    line: usize,
    history: &[(IdempotencyKey, Claim)],
    record: Logged,
) -> Result<String, ReplayError> {
    let built: Vec<String> = history
        .iter()
        .map(|(key, claim)| format!("        ({}, {}),", rust_key(*key), rust_claim(claim)))
        .collect();
    let check = match record {
        Logged::Command { input, outcome } => {
            let (key, claim) = input.parse().map_err(|r| unreadable(line, r))?;
            command_check(line, &rust_key(key), &rust_claim(&claim), outcome)?
        }
        Logged::Query { input, outcome } => query_check(input, &outcome),
        Logged::Refused { .. } => return Err(ReplayError::NothingReachedTheCore { line }),
    };
    let mut text = vec![
        format!(
            "/// Line {line} of a request log written by `{sha}`: the accepted requests before it, then"
        ),
        "/// this line, judged by the spec and decided as logged. Rename it after what happened."
            .to_owned(),
        "#[test]".to_owned(),
        format!("fn incident_line_{line}() {{"),
        "    let before = state_after(&[".to_owned(),
    ];
    text.extend(built);
    text.extend(["    ]);".to_owned(), check, "}".to_owned()]);
    Ok(text.join("\n"))
}

fn command_check(
    line: usize,
    key: &str,
    claim: &str,
    outcome: CommandOutcome,
) -> Result<String, ReplayError> {
    let rendered = |events: Vec<StoredEvent>| rust_events(events).map_err(|r| unreadable(line, r));
    let accepted = |how: &str, events: String| {
        format!(
            "assert_eq!(\n        kinds(&decide(&before, &request)),\n        Ok(Accepted::{how}({events})),\n        \"the outcome the log records\"\n    );"
        )
    };
    let expected = match outcome {
        CommandOutcome::Events(events) => accepted("Now", rendered(events)?),
        CommandOutcome::Retry(told) => accepted("Retry", rendered(told)?),
        CommandOutcome::Refused(refusal) => {
            let error = match refusal {
                crate::log::Refusal::NotFound => DecideError::NotFound,
                crate::log::Refusal::IdSpaceExhausted => DecideError::IdSpaceExhausted,
                crate::log::Refusal::KeyReused => DecideError::KeyReused,
            };
            format!(
                "assert_eq!(\n        kinds(&decide(&before, &request)),\n        Err(DecideError::{error:?}),\n        \"the outcome the log records\"\n    );"
            )
        }
        CommandOutcome::NotPersisted => "assert!(\n        matches!(decide(&before, &request), Ok(Accepted::Now(_))),\n        \"carried out, as logged (its journal write failed, so nothing changed)\"\n    );".to_owned(),
    };
    Ok(format!(
        "    let request = envelope({key}, &{claim});\n    spec::check_step(decide, &before, &request).expect(\"the step obeys the spec\");\n    {expected}"
    ))
}

fn query_check(input: QueryInput, outcome: &QueryOutcome) -> String {
    let (reader, query) = input.parse();
    let expected = match outcome {
        QueryOutcome::Todos(ids) => format!(
            "Ok(vec![{}])",
            ids.iter()
                .map(|id| format!("todo({id})"))
                .collect::<Vec<_>>()
                .join(", ")
        ),
        QueryOutcome::Todo(id) => format!("Ok(vec![todo({id})])"),
        QueryOutcome::Refused(crate::log::ReadRefusal::NotFound) => {
            "Err(QueryError::NotFound)".to_owned()
        }
    };
    format!(
        "    let read = reading(user({}), {});\n    spec::check_query(query, &before, &read).expect(\"the read obeys the spec\");\n    assert_eq!(\n        ids(&query(&before, &read)),\n        {expected},\n        \"the answer the log records\"\n    );",
        reader.get(),
        rust_query(query)
    )
}

fn rust_key(key: IdempotencyKey) -> String {
    format!("key({:?})", key_text(key))
}

fn rust_user(user: UserId) -> String {
    format!("user({})", user.get())
}

fn rust_actor(actor: Option<UserId>) -> String {
    actor.map_or_else(|| "None".to_owned(), |u| format!("Some({})", rust_user(u)))
}

fn rust_claim(claim: &Claim) -> String {
    match claim {
        Claim::Guest(GuestCmd::Log { message }) => {
            format!("Claim::Guest(GuestCmd::Log {{ message: {message:?}.into() }})")
        }
        Claim::User(user, cmd) => format!("Claim::User({}, {})", rust_user(*user), rust_cmd(cmd)),
    }
}

fn rust_cmd(cmd: &UserCmd) -> String {
    match cmd {
        UserCmd::Create { title } => {
            format!("UserCmd::Create {{ title: title({:?}) }}", title.as_str())
        }
        UserCmd::Complete { id } => format!("UserCmd::Complete {{ id: todo({}) }}", id.get()),
        UserCmd::Reopen { id } => format!("UserCmd::Reopen {{ id: todo({}) }}", id.get()),
        UserCmd::Delete { id } => format!("UserCmd::Delete {{ id: todo({}) }}", id.get()),
        UserCmd::Log { message } => format!("UserCmd::Log {{ message: {message:?}.into() }}"),
    }
}

fn rust_query(query: Query) -> String {
    match query {
        Query::MyTodos => "Query::MyTodos".to_owned(),
        Query::Todo { id } => format!("Query::Todo {{ id: todo({}) }}", id.get()),
    }
}

fn rust_event(e: &EventKind) -> String {
    match e {
        EventKind::Created { id, owner, title } => format!(
            "EventKind::Created {{ id: todo({}), owner: {}, title: title({:?}) }}",
            id.get(),
            rust_user(*owner),
            title.as_str()
        ),
        EventKind::Completed { id, by } => format!(
            "EventKind::Completed {{ id: todo({}), by: {} }}",
            id.get(),
            rust_user(*by)
        ),
        EventKind::Reopened { id, by } => format!(
            "EventKind::Reopened {{ id: todo({}), by: {} }}",
            id.get(),
            rust_user(*by)
        ),
        EventKind::Deleted { id, by } => format!(
            "EventKind::Deleted {{ id: todo({}), by: {} }}",
            id.get(),
            rust_user(*by)
        ),
        EventKind::Logged { actor, message } => format!(
            "EventKind::Logged {{ actor: {}, message: {message:?}.into() }}",
            rust_actor(*actor)
        ),
        EventKind::KeyUsed { key, claim, told } => format!(
            "EventKind::KeyUsed {{ key: {}, claim: {}, told: vec![{}] }}",
            rust_key(*key),
            rust_claim(claim),
            told.iter().map(rust_event).collect::<Vec<_>>().join(", ")
        ),
    }
}

/// Logged events, read back through the border's parsers and rendered as `vec![…]`.
fn rust_events(events: Vec<StoredEvent>) -> Result<String, Reject> {
    let kinds = events
        .into_iter()
        .map(|e| e.parse().map(|kind| rust_event(&kind)))
        .collect::<Result<Vec<_>, _>>()?;
    Ok(format!("vec![{}]", kinds.join(", ")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{ALICE, BOB, app_with, headers, journal_file, log_of, memory_app};
    use crate::wire::{RawCmd, RawQuery, command};
    use crate::{App, GIT_SHA, ask, authenticate, journal::open_journal, run, to_request};
    use axum::http::StatusCode;
    use domain::Secret;
    use proptest::prelude::*;
    use server_core::{Envelope, Sessions};

    fn create(title: &str) -> RawCmd {
        RawCmd::Create {
            title: title.to_owned(),
        }
    }

    fn write(app: &App, token: Option<&str>, key: Option<u128>, raw: RawCmd) -> StatusCode {
        match run(app, &headers(token, key), "test", raw) {
            Ok(_) => StatusCode::OK,
            Err(response) => response.status(),
        }
    }

    fn read(app: &App, token: Option<&str>, raw: RawQuery) -> StatusCode {
        match ask(app, &headers(token, None), "test", raw) {
            Ok(_) => StatusCode::OK,
            Err(response) => response.status(),
        }
    }

    /// The recorded session, one log line per request (numbers as in the log).
    fn session(app: &App) {
        let steps = [
            write(app, Some(ALICE), Some(1), create("Buy milk")), // 1 accepted
            write(app, Some(ALICE), Some(1), create("Buy milk")), // 2 a retry
            write(app, Some(BOB), Some(2), RawCmd::Complete { id: 0 }), // 3 alice's: refused
            write(
                app,
                None,
                Some(3),
                RawCmd::Log {
                    message: "hello".into(),
                },
            ), // 4 a guest logs
            write(app, None, Some(4), create("x")),               // 5 border: login required
            write(app, Some(ALICE), None, create("y")),           // 6 border: no key
            write(app, Some(ALICE), Some(5), create("   ")),      // 7 border: empty title
            read(app, Some(ALICE), RawQuery::MyTodos),            // 8 her list
            read(app, Some(BOB), RawQuery::Todo { id: 0 }),       // 9 alice's: not found
            write(app, Some(ALICE), Some(6), RawCmd::Complete { id: 0 }), // 10
            write(app, Some(ALICE), Some(7), RawCmd::Delete { id: 0 }), // 11
        ];
        let expected = [200, 200, 404, 200, 401, 400, 422, 200, 404, 200, 200];
        assert_eq!(
            steps.map(|s| s.as_u16()),
            expected,
            "the session's statuses"
        );
    }

    fn recorded() -> String {
        let app = memory_app();
        session(&app);
        log_of(&app)
    }

    fn replayed(log: &str) -> Result<Report, ReplayError> {
        replay(log.as_bytes(), empty(), GIT_SHA, None)
    }

    /// The log with line `n` (from 1) changed by `change`.
    fn with_line(log: &str, n: usize, change: impl Fn(&str) -> String) -> String {
        log.lines()
            .enumerate()
            .map(|(i, l)| {
                if i.saturating_add(1) == n {
                    change(l)
                } else {
                    l.to_owned()
                }
            })
            .map(|l| l + "\n")
            .collect()
    }

    #[test]
    fn a_recorded_session_replays() {
        let log = recorded();
        assert_eq!(log.lines().count(), 11, "one line per request:\n{log}");
        assert_eq!(
            replayed(&log),
            Ok(Report::Replayed(Counts {
                commands: 6,
                queries: 2,
                refused: 3
            })),
            "{log}"
        );
    }

    #[test]
    fn a_tampered_outcome_is_reported_at_its_line() {
        let log = with_line(&recorded(), 3, |l| {
            l.replace(r#"{"refused":"not_found"}"#, r#"{"events":[]}"#)
        });
        assert_eq!(
            replayed(&log),
            Err(ReplayError::Differs {
                line: 3,
                logged: r#"{"events":[]}"#.into(),
                replayed: r#"{"refused":"not_found"}"#.into(),
            })
        );
        let read = with_line(&recorded(), 8, |l| l.replace("[0]", "[]"));
        assert!(
            matches!(replayed(&read), Err(ReplayError::Differs { line: 8, .. })),
            "a read's answer is compared too"
        );
    }

    /// A request logged as not persisted (its journal write failed) changed nothing: replay
    /// reruns it with a failing journal write, so the next request is decided on the same state.
    #[test]
    fn a_request_that_was_not_persisted_changes_nothing() {
        let log = recorded();
        let lines: Vec<&str> = log.lines().collect();
        let (head, _) = lines[0].split_once(r#""outcome":"#).unwrap();
        let unwritten = format!(r#"{head}"outcome":"not_persisted"}}"#);
        let first = format!("{unwritten}\n");
        assert_eq!(
            replayed(&first),
            Ok(Report::Replayed(Counts {
                commands: 1,
                queries: 0,
                refused: 0
            })),
            "the core accepts it again; the journal write fails again"
        );
        assert!(
            matches!(
                replayed(&with_line(&log, 1, |_| unwritten.clone())),
                Err(ReplayError::Differs { line: 2, .. })
            ),
            "so its retry on line 2 is no retry: it creates the todo"
        );
    }

    #[test]
    fn a_line_of_another_build_is_refused() {
        let ours = format!(r#""git_sha":"{GIT_SHA}""#);
        let log = with_line(&recorded(), 4, |l| {
            l.replace(&ours, r#""git_sha":"0f1e2d3""#)
        });
        let refused = replayed(&log).unwrap_err();
        assert_eq!(
            refused,
            ReplayError::OtherBuild {
                line: 4,
                logged: "0f1e2d3".into(),
                binary: GIT_SHA.into(),
            }
        );
        assert!(
            refused.to_string().contains("git checkout 0f1e2d3"),
            "{refused}"
        );
    }

    #[test]
    fn an_input_the_border_refuses_does_not_replay() {
        let log = with_line(&recorded(), 1, |l| l.replace("Buy milk", " "));
        assert!(
            matches!(replayed(&log), Err(ReplayError::Unreadable { line: 1, .. })),
            "the same title parser as HTTP"
        );
        let guest = with_line(&recorded(), 4, |l| {
            l.replace(
                r#""cmd":"log","message":"hello""#,
                r#""cmd":"delete","id":0"#,
            )
        });
        assert!(
            matches!(
                replayed(&guest),
                Err(ReplayError::Unreadable { line: 4, .. })
            ),
            "a guest's delete never reaches the core"
        );
    }

    /// A log that starts where a journal ended replays from that journal, not from nothing.
    #[test]
    fn a_log_replays_from_the_journal_it_continues() {
        let path = journal_file("replay-from");
        let before = app_with(open_journal(&path).unwrap());
        assert_eq!(
            write(&before, Some(ALICE), Some(1), create("Buy milk")),
            StatusCode::OK,
            "a todo before the restart"
        );
        drop(before);
        let at_restart = std::fs::read(&path).unwrap();
        let after = app_with(open_journal(&path).unwrap());
        assert_eq!(
            write(&after, Some(ALICE), Some(2), RawCmd::Complete { id: 0 }),
            StatusCode::OK,
            "completed after the restart"
        );
        let log = log_of(&after);
        let start = journal::restore(at_restart.as_slice()).unwrap();
        assert!(
            matches!(
                replay(log.as_bytes(), start, GIT_SHA, None),
                Ok(Report::Replayed(_))
            ),
            "from the journal"
        );
        assert!(
            matches!(replayed(&log), Err(ReplayError::Differs { line: 1, .. })),
            "from nothing, the todo is missing"
        );
        let _ignored = std::fs::remove_file(&path);
    }

    /// Without whitespace and trailing commas, so the comparison does not depend on how rustfmt
    /// lays the tests out.
    fn squash(text: &str) -> String {
        let bare: String = text.chars().filter(|c| !c.is_whitespace()).collect();
        bare.replace(",)", ")")
            .replace(",}", "}")
            .replace(",]", "]")
    }

    /// The tests `--emit-test` prints for lines 3, 4 and 9 of the recorded session are the ones
    /// at the end of `server-core/src/incident.rs`, which compile and pass there.
    #[test]
    fn emitted_tests_compile_in_the_core() {
        let incidents = squash(include_str!("../../server-core/src/incident.rs"));
        let log = recorded();
        for line in [3, 4, 9] {
            let Ok(Report::Test(test)) = replay(log.as_bytes(), empty(), GIT_SHA, Some(line))
            else {
                panic!("line {line} gives a test");
            };
            let test = test.replace(&format!("`{GIT_SHA}`"), "`dev`");
            assert!(
                incidents.contains(&squash(&test)),
                "line {line} is not in incident.rs as printed:\n{test}"
            );
        }
        assert_eq!(
            replay(log.as_bytes(), empty(), GIT_SHA, Some(5)),
            Err(ReplayError::NothingReachedTheCore { line: 5 }),
            "a border refusal"
        );
        assert_eq!(
            replay(log.as_bytes(), empty(), GIT_SHA, Some(12)),
            Err(ReplayError::NoSuchLine { line: 12 }),
            "past the end"
        );
    }

    /// A request of the random sessions below: who, with which key, asking what.
    #[derive(Clone, Debug)]
    enum Act {
        Write(Option<&'static str>, Option<u128>, RawCmd),
        Read(Option<&'static str>, RawQuery),
    }

    fn token() -> impl Strategy<Value = Option<&'static str>> {
        prop::sample::select(vec![None, Some(ALICE), Some(BOB)])
    }

    fn act() -> impl Strategy<Value = Act> {
        let titles = prop::sample::select(vec![
            "a".to_owned(),
            " b ".to_owned(),
            "  ".to_owned(),
            "x".repeat(201),
        ]);
        let raw = prop_oneof![
            titles.prop_map(|title| RawCmd::Create { title }),
            (0_u32..3).prop_map(|id| RawCmd::Complete { id }),
            (0_u32..3).prop_map(|id| RawCmd::Reopen { id }),
            (0_u32..3).prop_map(|id| RawCmd::Delete { id }),
            Just(RawCmd::Log {
                message: "m".into()
            }),
        ];
        let query = prop_oneof![
            Just(RawQuery::MyTodos),
            (0_u32..3).prop_map(|id| RawQuery::Todo { id }),
        ];
        prop_oneof![
            (token(), prop::option::of(0_u128..4), raw).prop_map(|(t, k, c)| Act::Write(t, k, c)),
            (token(), query).prop_map(|(t, q)| Act::Read(t, q)),
        ]
    }

    proptest! {
        /// Every logged line reads back to an input the core decides to the logged outcome:
        /// random sessions of guests, alice and bob (retries, foreign todos, border refusals,
        /// reads) through the real handlers' functions, then their log through `replay`.
        #[test]
        fn every_logged_session_replays(acts in prop::collection::vec(act(), 0..24)) {
            let app = memory_app();
            let statuses: Vec<StatusCode> = acts
                .iter()
                .map(|a| match a {
                    Act::Write(t, k, c) => write(&app, *t, *k, c.clone()),
                    Act::Read(t, q) => read(&app, *t, *q),
                })
                .collect();
            let log = log_of(&app);
            prop_assert_eq!(log.lines().count(), acts.len(), "one line per request");
            prop_assert!(
                matches!(replayed(&log), Ok(Report::Replayed(_))),
                "{:?}\n{:?}\n{}", replayed(&log), statuses, log
            );
        }

        /// The input of a line is what the core received: written down, as JSON, and read back
        /// through the border's parsers, it is the same key and the same claim.
        #[test]
        fn a_logged_input_reads_back_as_received(
            title in ".{0,210}",
            message in ".{0,20}",
            key: u128,
            id: u32,
            which in 0_u8..5,
            who in token(),
        ) {
            let raw = match which {
                0 => RawCmd::Create { title },
                1 => RawCmd::Complete { id },
                2 => RawCmd::Delete { id },
                3 => RawCmd::Reopen { id },
                _ => RawCmd::Log { message },
            };
            let mut sessions = Sessions::default();
            sessions.insert(Secret::new(ALICE.to_owned()), UserId::from_raw(1));
            let actor = authenticate(&sessions, &headers(who, None));
            // Refused at the border: nothing reached the core, nothing is replayed.
            let Ok(request) = command(raw).and_then(|cmd| to_request(actor, cmd)) else {
                return Ok(());
            };
            let envelope = Envelope { key: IdempotencyKey::from_raw(key), request };
            let line = serde_json::to_string(&crate::log::CommandInput::of(
                envelope.key,
                &Claim::of(&envelope.request),
            ))
            .unwrap();
            let back: crate::log::CommandInput = serde_json::from_str(&line).unwrap();
            prop_assert_eq!(back.parse(), Ok((envelope.key, Claim::of(&envelope.request))));
        }
    }
}
