//! # gate-shell – talks to the program outside
//!
//! Runs the program, carries out the core's effects, and hands back what the program said. No
//! decisions: a program that does not answer, or answers something else than a report, is
//! [`Event::Silent`] to the core.
//!
//! A program that accepts a command and then never answers blocks this example. A real shell
//! reads with a timeout and reports that as `Silent` too.

use domain::{Observed, Untrusted};
use gate_core::{Command, Effect, Event, Model, Screen, update, view};
use std::io::{self, BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, ChildStdout, Stdio};

/// The running program.
#[derive(Debug)]
pub struct Program {
    child: Child,
    to: ChildStdin,
    from: BufReader<ChildStdout>,
}

impl Program {
    /// Starts it.
    ///
    /// # Errors
    /// When it cannot be started.
    pub fn start(path: &Path) -> io::Result<Self> {
        let mut child = std::process::Command::new(path)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()?;
        let missing = || io::Error::other("no pipe to the program");
        let to = child.stdin.take().ok_or_else(missing)?;
        let from = BufReader::new(child.stdout.take().ok_or_else(missing)?);
        Ok(Self { child, to, from })
    }

    /// Sends one line and returns the answer, up to its closing `.`.
    ///
    /// # Errors
    /// When the program is gone.
    pub fn ask(&mut self, line: &str) -> io::Result<String> {
        writeln!(self.to, "{line}")?;
        self.to.flush()?;
        let mut answer = String::new();
        loop {
            let mut next = String::new();
            if self.from.read_line(&mut next)? == 0 {
                return Err(io::ErrorKind::UnexpectedEof.into());
            }
            if next.trim_end() == "." {
                return Ok(answer);
            }
            answer.push_str(&next);
        }
    }
}

impl Drop for Program {
    fn drop(&mut self) {
        // It may have ended by itself; either way it is collected.
        drop(self.child.kill());
        drop(self.child.wait());
    }
}

/// The core and the program it controls.
#[derive(Debug)]
pub struct Gate {
    program: Program,
    model: Model,
}

impl Gate {
    /// Connects the core to the program.
    #[must_use]
    pub fn new(program: Program) -> Self {
        Self {
            program,
            model: Model::default(),
        }
    }

    /// The program itself, for whoever else uses it.
    pub const fn program(&mut self) -> &mut Program {
        &mut self.program
    }

    /// What the user sees.
    #[must_use]
    pub fn screen(&self) -> Screen {
        view(&self.model)
    }

    /// Asks the program what is so now. A shell does this on a timer and when the program
    /// signals a change.
    pub fn refresh(&mut self) {
        let event = self.read();
        self.handle(&event);
    }

    /// One event from the user, with everything that follows from it.
    pub fn handle(&mut self, event: &Event) {
        let (model, effects) = update(std::mem::take(&mut self.model), event);
        self.model = model;
        for effect in effects {
            match effect {
                Effect::Send(command) => {
                    let line = match &command {
                        Command::Answer { allowed, name } => {
                            let verdict = if *allowed { "allow" } else { "deny" };
                            format!("answer {verdict} {}", name.as_str())
                        }
                        Command::Delete(name) => format!("delete {}", name.as_str()),
                    };
                    // Whether it arrived shows in the report that follows, not here.
                    drop(self.program.ask(&line));
                }
                Effect::Read => self.refresh(),
            }
        }
    }

    fn read(&mut self) -> Event {
        let mut report = String::new();
        for question in ["rules", "ask", "log"] {
            match self.program.ask(question) {
                Ok(answer) => report.push_str(&answer),
                Err(_) => return Event::Silent,
            }
        }
        Observed::from_message(Untrusted::new(report)).map_or(Event::Silent, Event::Reported)
    }
}
