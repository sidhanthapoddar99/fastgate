//! What a gate shows while it runs: its test rung as a run shows it, and the units of its other
//! rungs by name and time. The rung is a run, so this makes no line and no number of its own. It
//! only gives the run's view what the gate's worker sends on.

use crate::commands::tui::settings::theme_of;
use crate::frame::events::worker::Channel;
use crate::frame::events::{Plan, View, seen::Seen};
use crate::frame::spec::Ctx;
use crate::runview::{self, Picked};
use fastgate_queue::{Lease, Queue, launch::Interrupt};
use fastgate_run::verdict_cache::Answered;
use fastgate_store::{Home, ProjectId};
use fastgate_workspace::config::Loaded;

/// The view of one gate. It starts once the gate asks the queue, because one that stored passes
/// answer has nothing to show, and stays when the gate selects its work again.
pub(super) struct Shown {
    view: View,
    /// The test targets that the worker may tell of.
    targets: Vec<String>,
}

impl Shown {
    pub(super) fn start(ctx: &Ctx<'_>) -> Self {
        let view = View::start(ctx.json, ctx.admission.started());
        ctx.admission.show_in(view.live());
        Self {
            view,
            targets: Vec::new(),
        }
    }

    /// The gate is to run the tests that `picked` holds and `answered` leaves.
    pub(super) fn plan(
        &mut self,
        (loaded, home, project): (&Loaded, &Home, &ProjectId),
        picked: &Picked,
        answered: &Answered,
    ) {
        let live = self.view.live();
        live.plan(Plan {
            command: "gate",
            targets: runview::expected(
                (home, project),
                (&loaded.config.graph, &picked.targets),
                None,
            ),
            header: picked.header.clone(),
            // The gate keeps its own log once it ended.
            log: None,
            theme: theme_of(live, home),
        });
        for name in answered.passes.keys() {
            live.observe(None, Seen::reused(name));
        }
        self.targets.clone_from(&picked.targets);
    }

    /// The gate selects its work again, because of `why`. The next plan says what is done by then.
    pub(super) fn again(&self, why: &str) {
        self.view.live().again(why);
    }

    /// The gate holds its grant: the queue's readers see from now on what it does. What still runs
    /// when `interrupt` comes is what the report names.
    pub(super) fn granted(&self, queue: &Queue, lease: &Lease, interrupt: &Interrupt) {
        let live = self.view.live();
        live.stopped_by(interrupt.flag());
        // Only a view reads it, so a gate goes on without it.
        if let Ok(board) = queue.store.board(lease.run()) {
            live.share(board);
        }
    }

    /// The way for the gate's worker to say what it does.
    pub(super) fn channel(&self, lease: &Lease) -> Option<Channel<'static>> {
        let (live, targets) = (Some(self.view.live()), self.targets.clone());
        Channel::new(live, lease.run().as_str(), targets, None).map(Channel::with_units)
    }

    /// Ends the view before the gate prints. Gives what had not ended when it was stopped.
    pub(super) fn end(self) -> Vec<String> {
        self.view.end()
    }
}
