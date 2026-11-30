//! The foreground frame and its signal watcher share one terminal result.

use super::{Live, Mode, Stream};
use crate::frame::emit::{self, Printed};
use fast_gate_diag::{Diagnostic, codes::run as code};
use fast_gate_process::process::owned::{self, StopReport};
use std::sync::{Arc, Mutex, PoisonError};

pub(in crate::frame) struct Foreground {
    pub live: Live,
    terminal: Arc<Mutex<Option<Stream>>>,
}

impl Foreground {
    pub fn start(mode: Mode, max_output: usize) -> Self {
        let stream = Stream::start(mode, max_output);
        let live = stream.live.clone();
        let terminal = Arc::new(Mutex::new(Some(stream)));
        let on_stop = terminal.clone();
        owned::on_stop(move |report| interrupted(&on_stop, report));
        Self { live, terminal }
    }

    pub fn finish(self, printed: Printed) -> Printed {
        let mut terminal = self.terminal.lock().unwrap_or_else(PoisonError::into_inner);
        // Once the watcher starts retiring work, only it can claim the terminal report.
        if owned::stopping() {
            drop(terminal);
            owned::hold_if_stopping();
            unreachable!();
        }
        let stream = terminal
            .take()
            .expect("the foreground owns the settled report");
        drop(terminal);
        stream.finish(printed)
    }
}

fn interrupted(terminal: &Mutex<Option<Stream>>, report: StopReport) -> bool {
    let Some(stream) = terminal
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .take()
    else {
        return false;
    };
    let mut diagnostic = match report.retirement {
        Ok(()) => Diagnostic::error(&code::INTERRUPTED, "the run was interrupted")
            .note("every process of the run ended"),
        Err(why) => Diagnostic::error(
            &code::INTERRUPTED,
            "the run was interrupted and retirement was not proved",
        )
        .note(why),
    };
    if let Some(why) = report.scratch_fault {
        diagnostic = diagnostic.note(format!("private scratch could not be cleaned: {why}"));
    }
    let printed = emit::failed(stream.live.mode.json(), "run", &[diagnostic], 130);
    emit::write(&stream.finish(printed));
    true
}
