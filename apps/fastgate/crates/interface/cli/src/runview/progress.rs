//! The runner's events as the run's observations: given to the run's own frame when the targets
//! run in this process, or sent to the foreground that draws the run when they run in a queue
//! worker. This process prints nothing of its own while the targets run.

#[cfg(target_os = "linux")]
use crate::frame::events::worker::Client;
use crate::frame::events::{Live, seen::Seen};
use crate::frame::spec::Ctx;
use fastgate_run::driver::Event;

/// The most failures one runner process describes in full; every case still counts.
const FAILURES: usize = crate::runview::failures::MAX_FAILURES;

enum To<'a> {
    Live(&'a Live),
    #[cfg(target_os = "linux")]
    Worker(Client),
    Nobody,
}

pub(crate) struct Progress<'a> {
    to: To<'a>,
    failures: usize,
    run_id: &'a str,
    rerun: &'a str,
}

impl<'a> Progress<'a> {
    pub(crate) fn new(ctx: &'a Ctx<'_>, run_id: &'a str, rerun: &'a str) -> Self {
        #[cfg(target_os = "linux")]
        let part = ctx
            .run_worker
            .as_ref()
            .and_then(crate::frame::WorkerPlan::target)
            .and_then(|job| job.part.as_deref());
        let to = match (ctx.live, ctx.event_address) {
            // The runner reports straight to this process's frame, so its targets run here, one
            // after another.
            (Some(live), _) if live.observes() => {
                live.serial();
                To::Live(live)
            }
            #[cfg(target_os = "linux")]
            (None, Some(address)) => open(address, run_id, part),
            _ => To::Nobody,
        };
        Self {
            to,
            failures: 0,
            run_id,
            rerun,
        }
    }

    #[cfg(target_os = "linux")]
    pub(crate) fn case_failed(&mut self) -> fastgate_diag::Result<()> {
        let fault = |cause| {
            fastgate_diag::Diagnostic::error(&fastgate_diag::codes::run::CANNOT_START, cause)
        };
        match &mut self.to {
            To::Worker(client) => client
                .case_failed()
                .map_err(|error| fault(error.to_string()).into()),
            _ => Err(fault("the worker could not reach its local coordinator".into()).into()),
        }
    }

    pub(crate) fn event(&mut self, e: Event<'_>) {
        if matches!(self.to, To::Nobody) {
            return;
        }
        let describe = self.failures < FAILURES;
        let seen = Seen::of(e, self.rerun, describe);
        if let Seen::Case(case) = &seen
            && case.failure.is_some()
        {
            self.failures += 1;
        }
        match &mut self.to {
            To::Live(live) => live.observe(Some(self.run_id), seen),
            #[cfg(target_os = "linux")]
            To::Worker(client) => client.send(seen),
            To::Nobody => {}
        }
    }
}

#[cfg(target_os = "linux")]
fn open<'a>(
    address: &fastgate_exec::link::events::Endpoint,
    run_id: &str,
    part: Option<&str>,
) -> To<'a> {
    Client::open(address, run_id, part).map_or(To::Nobody, To::Worker)
}
