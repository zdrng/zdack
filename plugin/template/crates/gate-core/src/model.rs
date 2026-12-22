//! The state, its inputs and its outputs.

use alloc::string::String;
use alloc::vec::Vec;
use domain::{FromUntrusted, Observed, Requested, Untrusted};

/// The name of an app, as the program reports it.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct App(String);

/// The name of a rule.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct RuleName(String);

/// Not a name: empty, or with white space in it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NameError;

fn word(raw: String) -> Result<String, NameError> {
    if raw.is_empty() || raw.contains(char::is_whitespace) {
        Err(NameError)
    } else {
        Ok(raw)
    }
}

impl FromUntrusted<String> for App {
    type Error = NameError;
    fn from_untrusted(raw: String) -> Result<Self, NameError> {
        word(raw).map(Self)
    }
}

impl FromUntrusted<String> for RuleName {
    type Error = NameError;
    fn from_untrusted(raw: String) -> Result<Self, NameError> {
        word(raw).map(Self)
    }
}

impl App {
    /// The name as text.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl RuleName {
    /// The name as text.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// A rule of the program.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Rule {
    /// Its name.
    pub name: RuleName,
    /// The app it is about.
    pub app: App,
    /// Whether the app may connect.
    pub allowed: bool,
}

/// Everything the program says about itself at one moment.
#[derive(Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct Report {
    /// Its rules.
    pub rules: Vec<Rule>,
    /// The app it is asking about.
    pub question: Option<App>,
    /// The apps it refused without a rule.
    pub refused: Vec<App>,
}

/// The program sent something that is not a report.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReportError;

impl From<NameError> for ReportError {
    fn from(_: NameError) -> Self {
        Self
    }
}

fn name<T: FromUntrusted<String, Error = NameError>>(raw: &str) -> Result<T, NameError> {
    Untrusted::new(raw.into()).parse()
}

impl FromUntrusted<String> for Report {
    type Error = ReportError;

    /// Lines `rule NAME APP allow|deny`, `ask APP`, `refused APP`. Anything else is an error: a
    /// report that is only partly understood is not shown as fact.
    fn from_untrusted(raw: String) -> Result<Self, ReportError> {
        let mut report = Self::default();
        for line in raw.lines() {
            let mut words = line.split_whitespace();
            match (
                words.next(),
                words.next(),
                words.next(),
                words.next(),
                words.next(),
            ) {
                (Some("rule"), Some(rule), Some(app), Some(verdict @ ("allow" | "deny")), None) => {
                    report.rules.push(Rule {
                        name: name(rule)?,
                        app: name(app)?,
                        allowed: verdict == "allow",
                    });
                }
                (Some("ask"), Some(app), None, None, None) if report.question.is_none() => {
                    report.question = Some(name(app)?);
                }
                (Some("refused"), Some(app), None, None, None) => report.refused.push(name(app)?),
                _ => return Err(ReportError),
            }
        }
        Ok(report)
    }
}

/// What a command should have led to.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Change {
    /// This rule exists.
    Exists(Rule),
    /// No rule has this name.
    Gone(RuleName),
}

/// The program did not do what we asked: shown to the user, never hidden.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Drift {
    /// What we asked for.
    pub asked: Requested<Change>,
    /// The rules the program reported instead.
    pub reported: Vec<Rule>,
}

/// What can happen.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    /// The program answered a [`Effect::Read`].
    Reported(Observed<Report>),
    /// It did not answer, or not with a report.
    Silent,
    /// The user answers the open question.
    Answered {
        /// Whether the app may connect.
        allowed: bool,
        /// The name for the rule.
        name: RuleName,
    },
    /// The user deletes a rule on the screen.
    Deleted(RuleName),
}

/// A command to the program.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Command {
    /// Answers the open question.
    Answer {
        /// Whether the app may connect.
        allowed: bool,
        /// The name for the rule.
        name: RuleName,
    },
    /// Deletes a rule.
    Delete(RuleName),
}

/// What the shell does next, in this order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Effect {
    /// Sends a command.
    Send(Command),
    /// Asks the program for a [`Report`].
    Read,
}

/// The state.
#[derive(Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct Model {
    /// The last report, as long as nothing we did can have made it outdated.
    pub(crate) known: Option<Observed<Report>>,
    /// The command whose effect no report has shown yet.
    pub(crate) wanted: Option<Requested<Change>>,
    /// Where the program did something else than we asked.
    pub(crate) drift: Vec<Drift>,
}

/// What the user sees about one app.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Shown {
    /// It may connect.
    Allowed,
    /// It may not.
    Blocked,
    /// The user is asked first.
    AsksFirst,
    /// The program has not said, or its rules contradict each other. The safe state.
    Unknown,
}

/// What the user sees.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Screen {
    /// The rules, or `None` while they are not known.
    pub rules: Option<Vec<Rule>>,
    /// The app the program asks about.
    pub question: Option<App>,
    /// Apps that were refused without a question.
    pub refused: Vec<App>,
    /// Where the program did something else than the user asked.
    pub drift: Vec<Drift>,
}

impl Screen {
    /// What the screen says about `app`.
    #[must_use]
    pub fn about(&self, app: &App) -> Shown {
        let Some(rules) = &self.rules else {
            return Shown::Unknown;
        };
        let mut verdicts = rules.iter().filter(|r| r.app == *app).map(|r| r.allowed);
        match verdicts.next() {
            None => Shown::AsksFirst,
            Some(first) if verdicts.any(|other| other != first) => Shown::Unknown,
            Some(true) => Shown::Allowed,
            Some(false) => Shown::Blocked,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(raw: &str) -> Result<Report, ReportError> {
        Untrusted::new(raw.to_owned()).parse()
    }

    #[test]
    fn a_report_says_what_the_program_wrote() {
        let report =
            read("rule net mail allow\nrule net-2 web deny\nask chat\nrefused web\n").unwrap();
        let rules: Vec<(&str, &str, bool)> = report
            .rules
            .iter()
            .map(|r| (r.name.as_str(), r.app.as_str(), r.allowed))
            .collect();
        assert_eq!(
            rules,
            [("net", "mail", true), ("net-2", "web", false)],
            "names, apps and verdicts"
        );
        assert_eq!(report.question.unwrap().as_str(), "chat", "the question");
        assert_eq!(report.refused.len(), 1, "the refusal");
    }

    #[test]
    fn a_report_understood_only_in_part_is_no_report() {
        for raw in [
            "rule net mail maybe",
            "rule net mail allow now",
            "ask mail\nask web",
            "ask",
            "something new",
        ] {
            assert_eq!(read(raw), Err(ReportError), "{raw}");
        }
    }

    #[test]
    fn a_name_is_one_word() {
        for raw in ["", "two words", "line\nbreak"] {
            let name: Result<RuleName, NameError> = Untrusted::new(raw.to_owned()).parse();
            assert_eq!(name, Err(NameError), "{raw:?}");
        }
    }
}
