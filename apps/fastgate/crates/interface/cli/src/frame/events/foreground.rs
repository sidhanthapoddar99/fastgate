//! The foreground frame and its signal watcher share one terminal result.

use super::{INTERRUPTED, Live, Mode, Stream};
use crate::frame::emit::{self, Printed};
#[cfg(target_os = "linux")]
use fastgate_diag::{Diagnostic, codes::run as code};
#[cfg(target_os = "linux")]
use fastgate_exec::process::owned::{self, StopReport};
#[cfg(target_os = "linux")]
use std::sync::{Arc, Mutex, PoisonError};
use std::{
    sync::mpsc,
    time::{Duration, Instant},
};

const INTERRUPT_OUTPUT_BUDGET: Duration = Duration::from_millis(500);

pub(in crate::frame) struct Foreground {
    pub live: Live,
    #[cfg(target_os = "linux")]
    terminal: Arc<Mutex<Option<Stream>>>,
    #[cfg(target_os = "linux")]
    reported: mpsc::Sender<()>,
    #[cfg(not(target_os = "linux"))]
    stream: Stream,
}

#[cfg(target_os = "linux")]
impl Foreground {
    pub(crate) fn start(mode: Mode, max_output: usize) -> Self {
        let stream = Stream::start(mode, max_output);
        let live = stream.live.clone();
        let terminal = Arc::new(Mutex::new(Some(stream)));
        let on_stop = terminal.clone();
        let (reported, completion) = mpsc::channel();
        owned::on_stop(move |report| interrupted(&on_stop, &completion, report));
        Self {
            live,
            terminal,
            reported,
        }
    }

    pub(crate) fn finish(self, printed: Printed) -> u8 {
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
        let exit = if printed.exit == INTERRUPTED {
            write_until(stream, printed, Instant::now() + INTERRUPT_OUTPUT_BUDGET);
            INTERRUPTED
        } else {
            stream.finish(printed)
        };
        let _ = self.reported.send(());
        exit
    }
}

#[cfg(not(target_os = "linux"))]
impl Foreground {
    pub(crate) fn start(mode: Mode, max_output: usize) -> Self {
        let stream = Stream::start(mode, max_output);
        Self {
            live: stream.live.clone(),
            stream,
        }
    }

    pub(crate) fn finish(self, printed: Printed) -> u8 {
        if printed.exit == INTERRUPTED {
            write_until(
                self.stream,
                printed,
                Instant::now() + INTERRUPT_OUTPUT_BUDGET,
            );
            INTERRUPTED
        } else {
            self.stream.finish(printed)
        }
    }
}

#[cfg(target_os = "linux")]
fn interrupted(
    terminal: &Mutex<Option<Stream>>,
    completion: &mpsc::Receiver<()>,
    report: StopReport,
) -> bool {
    let deadline = Instant::now() + INTERRUPT_OUTPUT_BUDGET;
    let stream = terminal
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .take();
    if let Some(stream) = stream {
        let printed = interruption(&stream, report);
        write_until(stream, printed, deadline);
        true
    } else {
        // The foreground claimed its settled report. Let it finish if the output still drains.
        !before(completion, deadline)
    }
}

#[cfg(target_os = "linux")]
fn interruption(stream: &Stream, report: StopReport) -> Printed {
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
    emit::failed(stream.live.mode.json(), "run", &[diagnostic], INTERRUPTED)
}

fn write_until(stream: Stream, printed: Printed, deadline: Instant) {
    // Both the live writer's join and a terminal write can block in the kernel. Keep them on
    // one output thread so the owner can exit at the same cutoff without changing inherited FDs.
    let (reported, completion) = mpsc::channel();
    let writer = std::thread::Builder::new().name("fastgate interrupted output".into());
    if writer
        .spawn(move || {
            if Instant::now() < deadline {
                stream.finish_with(printed, |printed| {
                    if Instant::now() < deadline {
                        emit::deliver(printed)
                    } else {
                        Ok(())
                    }
                });
            }
            let _ = reported.send(());
        })
        .is_ok()
    {
        before(&completion, deadline);
    }
}

fn before(completion: &mpsc::Receiver<()>, deadline: Instant) -> bool {
    completion
        .recv_timeout(deadline.saturating_duration_since(Instant::now()))
        .is_ok()
}
