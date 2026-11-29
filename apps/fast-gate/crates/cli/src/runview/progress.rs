//! Live progress of a run, on stderr, only for a person at a terminal: never under `--json`, and
//! never when stderr is a pipe or a file, so an agent's output does not change shape with where it
//! is read. No colour: the same text reads the same in a log.

use fast_gate_run::Reported;
use fast_gate_run::driver::Event;
use std::io::{IsTerminal, Write};

/// A progress printer, or one that prints nothing.
pub struct Progress {
    live: bool,
    done: usize,
    failed: usize,
}

impl Progress {
    pub fn new(json: bool, quiet: bool) -> Self {
        Self {
            live: !json && !quiet && std::io::stderr().is_terminal(),
            done: 0,
            failed: 0,
        }
    }

    pub fn event(&mut self, e: Event<'_>) {
        let (target, r) = match e {
            Event::Start(name) => return self.line(&format!("run  {name}")),
            Event::Around(name) => {
                return self.line(&format!("around the first failure in {name}"));
            }
            Event::Case(target, r) => (target, r),
        };
        self.done += 1;
        if matches!(r.reported, Reported::Failed | Reported::TimedOut) {
            self.failed += 1;
            self.line(&format!("FAIL {target} {}", r.id));
        } else if self.done.is_multiple_of(200) {
            self.line(&format!(
                "     {} cases ended, {} failed",
                self.done, self.failed
            ));
        }
    }

    fn line(&self, text: &str) {
        if self.live {
            let _ = writeln!(std::io::stderr().lock(), "{text}");
        }
    }
}
