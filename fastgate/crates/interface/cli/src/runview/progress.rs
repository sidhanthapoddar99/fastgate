//! The runner's events as the run's observations: given to the run's own frame when the targets
//! run in this process, or sent to the foreground that draws the run when they run in a queue
//! worker. This process prints nothing of its own while the targets run.

use crate::commands::open_ends::failed;
use crate::frame::events::worker::Client;
use crate::frame::events::{Live, seen::Seen};
use crate::frame::spec::Ctx;
use fastgate_base::sync::lock;
use fastgate_exec::process::room::Told;
use fastgate_run::driver::Event;
use fastgate_run::{running, verdict_cache};
use std::sync::{Arc, Mutex};

/// The most failures one runner process describes in full; every case still counts.
const FAILURES: usize = crate::runview::failures::MAX_FAILURES;

enum To {
    Live(Live),
    Worker(Client),
    Nobody,
}

/// The way out of this process. The run's thread sends what its targets do, and each thread that
/// starts a command what that start waits for.
struct Out {
    to: To,
    run_id: String,
    /// The target that runs now, and its part.
    now: (String, Option<String>),
}

impl Out {
    fn send(&mut self, seen: Seen) {
        if let Seen::Start { target, part } = &seen {
            self.now = (target.clone(), part.clone());
        }
        match &mut self.to {
            To::Live(live) => live.observe(Some(&self.run_id), seen),
            To::Worker(client) => client.send(seen),
            To::Nobody => {}
        }
    }
}

pub(crate) struct Progress<'a> {
    out: Arc<Mutex<Out>>,
    failures: usize,
    rerun: &'a str,
    /// Where a gate finds what failed when it stops this process.
    failed: Option<failed::Notes<'a>>,
}

impl<'a> Progress<'a> {
    /// `first` is the target, and its part, that the run starts with.
    pub(crate) fn new(
        ctx: &Ctx<'_>,
        run_id: &str,
        rerun: &'a str,
        first: (String, Option<String>),
    ) -> Self {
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
                To::Live(live.clone())
            }
            (None, Some(address)) => open(address, run_id, part),
            _ => To::Nobody,
        };
        let out = Out {
            to,
            run_id: run_id.to_owned(),
            now: first,
        };
        Self {
            out: Arc::new(Mutex::new(out)),
            failures: 0,
            rerun,
            failed: None,
        }
    }

    /// Leaves every failure in `notes` too.
    pub(crate) fn notes(&mut self, notes: failed::Notes<'a>) {
        self.failed = Some(notes);
    }

    /// Sends on what a start tells of its wait, as the wait of the target that runs then.
    pub(crate) fn teller(&self) -> Arc<dyn Fn(Told<'_>) + Send + Sync> {
        let out = Arc::clone(&self.out);
        Arc::new(move |told| {
            let mut out = lock(&out);
            let (target, part) = out.now.clone();
            if let Some(seen) = Seen::told(told, target, part) {
                out.send(seen);
            }
        })
    }

    /// Sends on which tests have run for a while.
    pub(crate) fn hears(&self) -> impl Fn(running::Told<'_>) + Send + Sync + use<> {
        let out = Arc::clone(&self.out);
        move |told| lock(&out).send(Seen::tests(&told))
    }

    /// Sends on what the run waits for while it installs a tool.
    pub(crate) fn tools(&self) -> verdict_cache::TellsTools<'static> {
        let out = Arc::clone(&self.out);
        Box::new(move |why| lock(&out).send(Seen::Tool { why }))
    }

    pub(crate) fn case_failed(&mut self) -> fastgate_diag::Result<()> {
        let fault = |cause| {
            fastgate_diag::Diagnostic::error(&fastgate_diag::codes::run::CANNOT_START, cause)
        };
        match &mut lock(&self.out).to {
            To::Worker(client) => client
                .case_failed()
                .map_err(|error| fault(error.to_string()).into()),
            _ => Err(fault("the worker could not reach its local coordinator".into()).into()),
        }
    }

    pub(crate) fn event(&mut self, e: Event<'_>) {
        if let Some(failed) = &mut self.failed {
            failed.see(&e);
        }
        if matches!(lock(&self.out).to, To::Nobody) {
            return;
        }
        let describe = self.failures < FAILURES;
        let seen = Seen::of(e, self.rerun, describe);
        if let Seen::Case(case) = &seen
            && case.failure.is_some()
        {
            self.failures += 1;
        }
        lock(&self.out).send(seen);
    }
}

fn open(address: &fastgate_link::events::Endpoint, run_id: &str, part: Option<&str>) -> To {
    Client::open(address, run_id, part).map_or(To::Nobody, To::Worker)
}
