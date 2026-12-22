//! The parent's side of one case on a long-lived supervisor: the case's two pipes, read as they
//! fill, and the supervisor's answer, all in one poll loop.

use super::super::report::Outcome;
use super::super::{CLEANUP, SUPERVISION_FAILED, supervisor_failed, wire};
use super::Supervisor;
use crate::process::capture::ByteBudget;
use crate::process::owned;
use rustix::event::{PollFd, PollFlags, Timespec, poll};
use std::io::{self, PipeReader, Read};
use std::os::unix::net::UnixStream;
use std::time::{Duration, Instant};

/// How often a case with a stop check asks it.
pub(super) const STOP_POLL: Duration = Duration::from_millis(20);

/// Why a case ended without an outcome.
pub(super) enum Trouble {
    /// Its caller stopped it.
    Stopped,
    /// Its supervisor gave it up, ended, or did not answer in time, or its output broke its
    /// bound. The supervisor's own end tells the rest.
    Unproved,
    /// The parent's side of the exchange failed.
    Failed(io::Error),
}

impl From<io::Error> for Trouble {
    fn from(error: io::Error) -> Self {
        Self::Failed(error)
    }
}

/// What the supervisor said about its case, once it said all of it or ended.
enum Reply {
    Done(Outcome),
    Refused(wire::Refusal),
    Gone,
}

/// One case's side of the parent: its two pipes, read as they fill, and the supervisor's answer.
pub(super) struct Exchange {
    /// A pipe is dropped once it closes, or once its output broke the bound or could not be read.
    pipes: [Option<PipeReader>; 2],
    /// Which pipes broke the bound or could not be read; what they held is dropped.
    lost: [bool; 2],
    pub(super) captured: [Vec<u8>; 2],
    budget: ByteBudget,
    answer: Vec<u8>,
    reply: Option<Reply>,
}

/// Which source a ready descriptor is.
const CONTROL: usize = 2;

impl Exchange {
    pub(super) fn new(pipes: [PipeReader; 2], budget: ByteBudget) -> Self {
        Self {
            pipes: pipes.map(Some),
            lost: [false; 2],
            captured: [Vec::new(), Vec::new()],
            budget,
            answer: Vec::new(),
            reply: None,
        }
    }

    fn closed(&self) -> bool {
        self.pipes.iter().all(Option::is_none)
    }

    /// Reads until the supervisor answered and both pipes closed. Every case process holds the
    /// pipes only while it lives, and the supervisor answers only once none is left, so after
    /// the answer only buffered output remains; pipes still open past the cleanup time leave the
    /// case unproved.
    pub(super) fn run(
        &mut self,
        control: &UnixStream,
        limit: Instant,
        stop: Option<&dyn Fn() -> bool>,
    ) -> Result<Outcome, Trouble> {
        let mut deadline = limit;
        let mut answered = false;
        loop {
            match &self.reply {
                Some(Reply::Done(outcome)) if self.closed() => return Ok(outcome.clone()),
                Some(Reply::Done(_)) if !answered => {
                    answered = true;
                    deadline = Instant::now() + CLEANUP;
                }
                Some(Reply::Refused(_) | Reply::Gone) => return Err(Trouble::Unproved),
                _ => {}
            }
            let now = Instant::now();
            if now >= deadline {
                return Err(Trouble::Unproved);
            }
            if self.reply.is_none() && stop.is_some_and(|stop| stop()) {
                return Err(Trouble::Stopped);
            }
            let mut wait = deadline - now;
            if stop.is_some() {
                wait = wait.min(STOP_POLL);
            }
            if !self.step(control, wait)? {
                return Err(Trouble::Unproved);
            }
        }
    }

    /// Stops the supervisor and reads what is left: the rest of the output and, when it still
    /// answers, why it gave the case up. Then it reaps the supervisor and tells the failure in the
    /// words a supervisor started for this case alone gives: its exit status, then its standard
    /// error, which is the case's own followed by the supervisor's reason.
    ///
    /// It stops the case, then waits for the supervisor's answer and its exit within one cleanup
    /// time. Apart from the error, whether the case's processes are shown gone: only the
    /// supervisor's answer shows it, an outcome with no survivors as on the normal path, or its word
    /// that it retired them.
    pub(super) fn unproved(&mut self, supervisor: &mut Supervisor) -> (io::Error, bool) {
        supervisor.stop();
        let end = Instant::now() + CLEANUP;
        while self.reply.is_none() || !self.closed() {
            let now = Instant::now();
            if now >= end || self.step(&supervisor.control, end - now).is_err() {
                break;
            }
        }
        let status = match supervisor.retire_by(end) {
            Ok(Some(status)) => status,
            Ok(None) => {
                let why = "the case supervisor was already retired";
                return (io::Error::other(why), false);
            }
            Err(why) => {
                owned::block_launches();
                return (io::Error::other(why), false);
            }
        };
        if self.lost[1] {
            self.captured[1].clear();
        }
        let retired = match &self.reply {
            Some(Reply::Done(outcome)) => !outcome.survivors,
            Some(Reply::Refused(refusal)) => {
                let line = format!("{SUPERVISION_FAILED}{}\n", refusal.why);
                self.captured[1].extend_from_slice(line.as_bytes());
                refusal.retired
            }
            Some(Reply::Gone) | None => false,
        };
        (supervisor_failed(status, &self.captured[1]), retired)
    }

    /// Waits up to `wait` and reads whatever became ready. False when a pipe's output broke its
    /// bound or could not be read.
    fn step(&mut self, control: &UnixStream, wait: Duration) -> io::Result<bool> {
        let mut kept = true;
        for ready in self.ready(control, wait)? {
            if ready == CONTROL {
                self.read_answer(control)?;
            } else {
                kept &= self.read_pipe(ready);
            }
        }
        Ok(kept)
    }

    fn ready(&self, control: &UnixStream, wait: Duration) -> io::Result<Vec<usize>> {
        let mut fds = Vec::with_capacity(3);
        let mut sources = Vec::with_capacity(3);
        for (index, pipe) in self.pipes.iter().enumerate() {
            if let Some(pipe) = pipe {
                fds.push(PollFd::new(pipe, PollFlags::IN));
                sources.push(index);
            }
        }
        if self.reply.is_none() {
            fds.push(PollFd::new(control, PollFlags::IN));
            sources.push(CONTROL);
        }
        let timeout = Timespec::try_from(wait).map_err(io::Error::other)?;
        match poll(&mut fds, Some(&timeout)) {
            Ok(_) => {}
            Err(rustix::io::Errno::INTR) => return Ok(Vec::new()),
            Err(error) => return Err(error.into()),
        }
        Ok(fds
            .iter()
            .zip(sources)
            .filter(|(fd, _)| !fd.revents().is_empty())
            .map(|(_, source)| source)
            .collect())
    }

    /// Reads one chunk of a pipe. A pipe that broke the shared bound or could not be read is
    /// dropped with what it held, so its writers stop, and the case is unproved.
    fn read_pipe(&mut self, index: usize) -> bool {
        let Some(pipe) = &self.pipes[index] else {
            return true;
        };
        let mut chunk = [0; 8192];
        let read = match (&*pipe).read(&mut chunk) {
            Err(error) if error.kind() == io::ErrorKind::Interrupted => return true,
            read => read,
        };
        match read {
            Ok(0) => {
                self.pipes[index] = None;
                true
            }
            Ok(count) if self.budget.charge(count) => {
                self.captured[index].extend_from_slice(&chunk[..count]);
                true
            }
            Ok(_) | Err(_) => {
                self.pipes[index] = None;
                self.lost[index] = true;
                self.captured[index].clear();
                false
            }
        }
    }

    /// Reads what the supervisor sent. Its one line is the case's outcome or why it could not
    /// supervise the case; its end before a whole line is that it ended. A line that breaks the
    /// protocol is an error.
    fn read_answer(&mut self, control: &UnixStream) -> io::Result<()> {
        let mut chunk = [0; 512];
        let count = match (&*control).read(&mut chunk) {
            Ok(count) => count,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => return Ok(()),
            Err(error) => return Err(error),
        };
        if count == 0 {
            self.reply = Some(Reply::Gone);
            return Ok(());
        }
        self.answer.extend_from_slice(&chunk[..count]);
        let Some(end) = self.answer.iter().position(|byte| *byte == b'\n') else {
            return if self.answer.len() > wire::REPLY_LIMIT {
                Err(io::Error::other("the case supervisor's answer is too long"))
            } else {
                Ok(())
            };
        };
        if end + 1 != self.answer.len() {
            return Err(io::Error::other(
                "the case supervisor sent more than one answer",
            ));
        }
        self.reply = Some(match wire::read_answer(&self.answer)? {
            Ok(outcome) => Reply::Done(outcome),
            Err(why) => Reply::Refused(why),
        });
        Ok(())
    }
}
