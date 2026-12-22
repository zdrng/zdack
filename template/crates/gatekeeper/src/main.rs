//! # gatekeeper – an example of a program outside
//!
//! Stands for a program someone else wrote: a small firewall daemon that asks a user interface
//! about connections it has no rule for. The project does not control it, so nothing here is
//! specified, and the documentation below is all its users get. Replace it with the real program.
//!
//! One command per line on stdin; every answer ends with a line `.`:
//!
//! * `version` – name and version
//! * `connect APP` – an app connects: `allowed`, `denied` or `asked`
//! * `ask` – the open question for the user interface: `ask APP`, or nothing
//! * `answer allow|deny NAME` – answers it and stores a rule with this name
//! * `delete NAME` – deletes a rule
//! * `rules` – `rule NAME APP allow|deny` for every rule
//! * `log` – `refused APP` for every connection refused without a rule
//! * `probe APP` – what would happen to a connection now: `allow`, `deny` or `ask`

use std::collections::BTreeMap;
use std::io::{self, BufRead, Write};

#[derive(Default)]
struct Gatekeeper {
    /// Name → app and whether it is allowed.
    rules: BTreeMap<String, (String, bool)>,
    asking: Option<String>,
    refused: Vec<String>,
}

const fn word(allowed: bool) -> &'static str {
    if allowed { "allow" } else { "deny" }
}

impl Gatekeeper {
    fn rule_for(&self, app: &str) -> Option<bool> {
        self.rules
            .values()
            .find_map(|(of, allowed)| (of == app).then_some(*allowed))
    }

    fn connect(&mut self, app: &str) -> &'static str {
        match self.rule_for(app) {
            Some(true) => "allowed",
            Some(false) => "denied",
            None if self.asking.is_none() => {
                self.asking = Some(app.into());
                "asked"
            }
            // One question at a time; whatever comes meanwhile is refused.
            None => {
                self.refused.push(app.into());
                "denied"
            }
        }
    }

    fn answer(&mut self, allowed: bool, name: &str) {
        let Some(app) = self.asking.take() else {
            return;
        };
        // A name that is taken gets a number.
        let mut free = name.to_owned();
        let mut n = 2_u32;
        while self.rules.contains_key(&free) {
            free = format!("{name}-{n}");
            n = n.saturating_add(1);
        }
        self.rules.insert(free, (app, allowed));
    }

    fn handle(&mut self, line: &str) -> Vec<String> {
        let words: Vec<&str> = line.split_whitespace().collect();
        match words.as_slice() {
            ["version"] => vec![format!("gatekeeper {}", env!("CARGO_PKG_VERSION"))],
            ["connect", app] => vec![self.connect(app).into()],
            ["ask"] => self.asking.iter().map(|app| format!("ask {app}")).collect(),
            ["answer", verdict @ ("allow" | "deny"), name] => {
                self.answer(*verdict == "allow", name);
                vec![]
            }
            ["delete", name] => {
                self.rules.remove(*name);
                vec![]
            }
            ["rules"] => self
                .rules
                .iter()
                .map(|(name, (app, allowed))| format!("rule {name} {app} {}", word(*allowed)))
                .collect(),
            ["log"] => self
                .refused
                .iter()
                .map(|app| format!("refused {app}"))
                .collect(),
            ["probe", app] => vec![self.rule_for(app).map_or("ask", word).into()],
            _ => vec!["error".into()],
        }
    }
}

fn main() -> io::Result<()> {
    let mut gatekeeper = Gatekeeper::default();
    let mut out = io::stdout().lock();
    for line in io::stdin().lock().lines() {
        for answer in gatekeeper.handle(&line?) {
            writeln!(out, "{answer}")?;
        }
        writeln!(out, ".")?;
        out.flush()?;
    }
    Ok(())
}
