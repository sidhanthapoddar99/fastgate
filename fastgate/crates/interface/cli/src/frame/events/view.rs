//! The progress of a command that prints its own report at its end, such as a gate: the same model
//! and the same lines as those of a run, and none of a run's report.

use super::{Live, Mode, Stream};
use std::time::Instant;

pub(crate) struct View(Stream);

impl View {
    /// Starts the lines of a command that began at `began`. They stay empty until it has a plan.
    pub(crate) fn start(json: bool, began: Instant) -> Self {
        Self(Stream::since(
            began,
            Mode::of_output(json),
            super::MAX_OUTPUT,
        ))
    }

    pub(crate) fn live(&self) -> &Live {
        &self.0.live
    }

    /// Ends the lines, so that the command can print. Gives what had not ended when it was told to
    /// stop, as the report of a stopped run says it.
    pub(crate) fn end(mut self) -> Vec<String> {
        let running = {
            let mut state = self.0.live.lock();
            state.progress.at_stop(Instant::now()).to_vec()
        };
        self.0.close_writer();
        running
    }
}
