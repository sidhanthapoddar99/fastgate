//! One strace session: its words before the command, and the stream it decoded.

use super::mode::{Mode, Setup};
use super::{FINALIZATION_BUDGET, STRACE, bounded, tracer_supported, version};
use crate::{QuestionLog, Unkeyable, probe, trace};
use fastgate_process::ClosedLaunch;
use std::{
    fs::File,
    io,
    os::fd::{AsFd, AsRawFd, BorrowedFd, OwnedFd},
    path::PathBuf,
    time::Instant,
};

pub struct WriteTraceDiagnostics {
    pub complete: bool,
    pub read_only_denials: usize,
}

/// Launch evidence from strace's private narrow stream, independent of captured tool output.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum NarrowStart {
    /// A complete trace of a rejected initial exec, with no executed payload image.
    FailedExec,
    /// Strace supplied no bytes. This alone does not establish what ran.
    Empty,
    /// The payload may have run. This includes incomplete or refused recordings.
    Unproven,
}

pub struct Trace {
    pub(super) mode: Mode,
    pub(super) writer: OwnedFd,
    reader: bounded::TraceReader,
}

impl Trace {
    pub(super) fn start(cwd: PathBuf, scratch: Option<PathBuf>, setup: Setup) -> io::Result<Self> {
        let mode = setup.mode();
        let (writer, reader) = bounded::TraceReader::start(cwd, scratch, setup)?;
        Ok(Self {
            mode,
            writer,
            reader,
        })
    }

    pub fn ordinary(root: PathBuf, cwd: PathBuf, scratch: Option<PathBuf>) -> io::Result<Self> {
        if !tracer_supported()? {
            return Err(io::Error::other(
                "the supported strace recorder is unavailable",
            ));
        }
        Self::start(
            cwd,
            scratch,
            Setup::Ordinary(crate::ordinary::Observing::new(root)),
        )
    }

    /// Records the question log of the command `launch` starts closed, in `cwd`, for the checkout
    /// at `root`. Reads and mappings go untraced, which only a closed launch makes safe,
    /// so a narrow trace needs the launch's token.
    pub fn narrow(root: PathBuf, cwd: PathBuf, launch: ClosedLaunch) -> io::Result<Self> {
        Self::narrow_with_scratch(root, cwd, Vec::new(), launch)
    }

    /// A closed case launch waits for cgroup placement in fastgate's own helper.
    /// Recording starts at the verified exec of the case program.
    pub fn narrow_case(
        root: PathBuf,
        cwd: PathBuf,
        program: PathBuf,
        launch: ClosedLaunch,
    ) -> io::Result<Self> {
        drop(launch);
        let helper = std::env::current_exe()?;
        if !program.is_absolute() || program.to_str().is_none() || helper.to_str().is_none() {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        if !tracer_supported()? {
            return Err(io::Error::other(
                "the supported strace recorder is unavailable",
            ));
        }
        Self::start(
            cwd,
            None,
            Setup::Case {
                root,
                helper,
                program,
            },
        )
    }

    /// [`Trace::narrow`] for tools that keep their own work in `scratch`, such as Cargo's build
    /// directory and its package cache lock. The run may rewrite files there that an earlier run
    /// left. Anywhere else, a write to a file the run did not make refuses the log. Each entry
    /// must be the directory's real path, because writes are placed by the kernel's name for
    /// each file.
    pub fn narrow_with_scratch(
        root: PathBuf,
        cwd: PathBuf,
        scratch: Vec<PathBuf>,
        launch: ClosedLaunch,
    ) -> io::Result<Self> {
        Self::narrow_with_cargo(root, cwd, scratch, None, launch)
    }

    /// A narrow launch with a verified selection of Cargo's bookkeeping files.
    pub fn narrow_with_cargo(
        root: PathBuf,
        cwd: PathBuf,
        scratch: Vec<PathBuf>,
        cargo: Option<crate::CargoBookkeeping>,
        launch: ClosedLaunch,
    ) -> io::Result<Self> {
        drop(launch);
        if !tracer_supported()? {
            return Err(io::Error::other(
                "the supported strace recorder is unavailable",
            ));
        }
        Self::start(
            cwd,
            None,
            Setup::Narrow {
                root,
                scratch,
                private_scratch: None,
                cargo: cargo.map(Box::new),
            },
        )
    }

    pub fn finish_ordinary(
        self,
        exit: Option<i32>,
        deadline: Instant,
    ) -> Result<Vec<crate::ordinary::InputStamp>, Unkeyable> {
        let parsed = self
            .finish(deadline)
            .map_err(|_| Unkeyable::IncompleteTrace)?;
        if let Some(gap) = parsed.gap {
            return Err(Unkeyable::UnsupportedOperation(gap));
        }
        if !parsed.matches_exit(exit) {
            return Err(Unkeyable::IncompleteTrace);
        }
        if let Some(why) = parsed.faults.into_iter().next() {
            return Err(why);
        }
        let observation = parsed.ordinary.ok_or(Unkeyable::IncompleteTrace)?;
        probe::within(deadline, move || observation.finish(deadline))
            .map_err(|_| Unkeyable::FinalizationTimedOut)?
    }

    /// The question log once the command exited with `exit` and every process it started has
    /// retired, or the first reason the trace cannot give one. A trace that is not narrow gives
    /// none.
    pub fn finish_narrow(
        self,
        exit: Option<i32>,
        deadline: Instant,
    ) -> Result<QuestionLog, Unkeyable> {
        self.finish_narrow_with_start(exit, deadline).0
    }

    /// Finishes the narrow log and distinguishes a proved exec failure from a lost record.
    pub fn finish_narrow_with_start(
        self,
        exit: Option<i32>,
        deadline: Instant,
    ) -> (Result<QuestionLog, Unkeyable>, NarrowStart) {
        if self.mode != Mode::Narrow {
            return (Err(Unkeyable::IncompleteTrace), NarrowStart::Unproven);
        }
        let parsed = match self.finish(deadline) {
            Ok(parsed) => parsed,
            Err(why) => return (Err(finalization_reason(&why)), NarrowStart::Unproven),
        };
        let start = if parsed.only_failed_exec(exit) {
            NarrowStart::FailedExec
        } else if parsed.empty_stream {
            NarrowStart::Empty
        } else {
            NarrowStart::Unproven
        };
        (parsed.into_questions(exit), start)
    }

    pub fn writes(cwd: PathBuf, deadline: Option<Instant>, raw: File) -> io::Result<Self> {
        if !version::supported(STRACE, probe::deadline(deadline))? {
            return Err(io::Error::other(
                "the prepare audit requires the supported strace recorder",
            ));
        }
        Self::start(cwd, None, Setup::Writes(raw))
    }

    pub fn finish_write_diagnostics(self, exit: Option<i32>) -> io::Result<WriteTraceDiagnostics> {
        let parsed = self.finish(Instant::now() + FINALIZATION_BUDGET)?;
        Ok(WriteTraceDiagnostics {
            complete: parsed.writes.is_some()
                && !parsed.faults.contains(&Unkeyable::IncompleteTrace)
                && parsed.matches_exit(exit),
            read_only_denials: parsed.read_only_denials,
        })
    }

    pub fn prefix(&self) -> Vec<String> {
        self.mode.argv(STRACE, &self.output_name())
    }

    /// The case helper must retain the PID that the case supervisor waits on.
    pub fn detached_prefix(&self) -> Vec<String> {
        let mut argv = self.prefix();
        if self.mode == Mode::Narrow {
            argv.insert(2, "-D".into());
        }
        argv
    }

    /// The private output sink given to strace. A startup diagnostic can name this exact sink.
    pub fn output_name(&self) -> String {
        format!(
            "/proc/{}/fd/{}",
            std::process::id(),
            self.writer.as_raw_fd()
        )
    }

    /// The protected supervisor attaches this exact writer to strace's inherited stderr.
    pub fn inherited_output(&self, sample_exec: bool) -> (BorrowedFd<'_>, Vec<String>) {
        let mut argv = self.mode.argv(STRACE, "/proc/self/fd/2");
        if sample_exec {
            // Retain the actual image through the first exit entry for the procfd sample.
            argv.insert(
                argv.len() - 1,
                "--inject=exit,exit_group:delay_enter=20ms".into(),
            );
        }
        (self.writer.as_fd(), argv)
    }

    pub(super) fn finish(self, until: Instant) -> io::Result<trace::Parsed> {
        let Self { writer, reader, .. } = self;
        drop(writer);
        reader.finish(until)
    }
}

/// The refusal for a stream that could not be read to its end in time.
pub(super) fn finalization_reason(why: &io::Error) -> Unkeyable {
    if why.kind() == io::ErrorKind::TimedOut {
        Unkeyable::FinalizationTimedOut
    } else {
        Unkeyable::IncompleteTrace
    }
}
