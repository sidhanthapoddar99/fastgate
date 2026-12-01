//! Terminal progress and the runner's first masked failure.

use crate::frame::{
    events::{Live, worker::Client},
    spec::Ctx,
};
use fast_gate_run::Reported;
use fast_gate_run::driver::Event;
use std::io::{IsTerminal, Write};

pub struct Progress<'a> {
    terminal: bool,
    done: usize,
    failed: usize,
    first: bool,
    live: Option<&'a Live>,
    client: Option<Client>,
    run_id: &'a str,
    rerun: &'a str,
}

impl<'a> Progress<'a> {
    pub fn new(ctx: &'a Ctx<'_>, quiet: bool, run_id: &'a str, rerun: &'a str) -> Self {
        Self {
            terminal: !ctx.json && !quiet && std::io::stderr().is_terminal(),
            done: 0,
            failed: 0,
            first: false,
            live: ctx.live.filter(|live| live.accepts_failures()),
            client: ctx.event_address.and_then(Client::open),
            run_id,
            rerun,
        }
    }

    pub fn event(&mut self, e: Event<'_>) {
        let case = match e {
            Event::Start(name) => return self.line(&format!("run  {name}")),
            Event::Around(name) => {
                return self.line(&format!("around the first failure in {name}"));
            }
            Event::Case(case) => case,
        };
        self.done += 1;
        if matches!(case.result.reported, Reported::Failed | Reported::TimedOut) {
            self.failed += 1;
            self.report(&case);
        } else if self.done.is_multiple_of(200) {
            self.line(&format!(
                "     {} cases ended, {} failed",
                self.done, self.failed
            ));
        }
    }

    fn report(&mut self, case: &fast_gate_run::driver::CaseEvent<'_>) {
        if self.first || (self.live.is_none() && self.client.is_none()) {
            return;
        }
        if let Some(failure) = super::failures::observed(case, self.rerun) {
            self.first = true;
            if let Some(client) = self.client.take() {
                client.failure(self.run_id, case.part, failure);
            } else if let Some(live) = self.live {
                live.failure(Some(self.run_id), case.part, failure);
            }
        }
    }

    fn line(&self, text: &str) {
        if self.terminal {
            let _ = writeln!(std::io::stderr().lock(), "{text}");
        }
    }
}
