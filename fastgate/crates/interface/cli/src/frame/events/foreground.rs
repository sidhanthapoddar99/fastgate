//! The foreground frame and its signal watcher share one terminal result.

use super::{INTERRUPTED, Live, Mode, Stream};
use crate::frame::emit::{self, Printed};
use fastgate_base::sync::lock;
use fastgate_diag::{Diagnostic, codes::run as code};
use fastgate_exec::process::owned::{self, StopReport};
use std::sync::{Arc, Mutex};
use std::{
    sync::mpsc,
    time::{Duration, Instant},
};

const INTERRUPT_OUTPUT_BUDGET: Duration = Duration::from_secs(5);

pub(in crate::frame) struct Foreground {
    pub live: Live,
    terminal: Arc<Mutex<Option<Stream>>>,
    reported: mpsc::Sender<()>,
}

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
        let mut terminal = lock(&self.terminal);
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

fn interrupted(
    terminal: &Mutex<Option<Stream>>,
    completion: &mpsc::Receiver<()>,
    report: StopReport,
) -> bool {
    let deadline = Instant::now() + INTERRUPT_OUTPUT_BUDGET;
    let stream = lock(terminal).take();
    if let Some(stream) = stream {
        let printed = interruption(&stream, report);
        write_until(stream, printed, deadline);
        true
    } else {
        // The foreground claimed its settled report. Let it finish if the output still drains.
        !before(completion, deadline)
    }
}

fn interruption(stream: &Stream, report: StopReport) -> Printed {
    emit::failed(
        stream.live.mode.json(),
        "run",
        &[stopped(report)],
        INTERRUPTED,
    )
}

/// What a stop by a signal says: that the run was interrupted, and whether every process ended.
pub(in crate::frame) fn stopped(report: StopReport) -> Diagnostic {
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
    diagnostic
}

fn write_until(stream: Stream, printed: Printed, deadline: Instant) {
    // Both the live writer's join and a terminal write can block in the kernel. Keep them on
    // one output thread so the owner can exit at the same cutoff without changing inherited FDs.
    let (reported, completion) = mpsc::channel();
    let writer = std::thread::Builder::new().name("fastgate interrupted output".into());
    if writer
        .spawn(move || {
            finish_interrupted(stream, printed, emit::deliver);
            let _ = reported.send(());
        })
        .is_ok()
    {
        before(&completion, deadline);
    }
}

fn finish_interrupted(
    stream: Stream,
    printed: Printed,
    deliver: impl FnOnce(&Printed) -> fastgate_diag::Result<()>,
) {
    stream.finish_with(printed, deliver);
}

fn before(completion: &mpsc::Receiver<()>, deadline: Instant) -> bool {
    completion
        .recv_timeout(deadline.saturating_duration_since(Instant::now()))
        .is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use fastgate_exec::process::owned::StopReport;
    use serde_json::Value;

    #[test]
    fn interrupted_events_keep_their_summary_under_load() {
        assert!(
            INTERRUPT_OUTPUT_BUDGET >= Duration::from_secs(5),
            "500 ms is too tight for thread spawn and report flushing under load"
        );
        let stream = Stream::start(Mode::Events, 30);
        let printed = interruption(
            &stream,
            StopReport {
                retirement: Ok(()),
                scratch_fault: None,
            },
        );
        let mut delivered = None;
        finish_interrupted(stream, printed, |printed| {
            delivered = Some(printed.stdout.clone());
            Ok(())
        });
        let line = delivered.expect("interrupted stream must still deliver its summary");
        let summary: Value = serde_json::from_str(&line).expect("summary JSON");
        assert_eq!(summary["event"], "summary");
        assert_eq!(summary["report"]["exit_code"], INTERRUPTED);
    }
}
