//! Cases of a pool on long-lived supervisors: one supervisor for each case that runs at once,
//! taken when a case starts and given back when it ends cleanly, so each runs one case at a time.
//! The parent gives every case its own stdout and stderr pipes and reads them itself while the
//! case runs, with the supervisor's answer on the control socket. A supervisor that failed, was
//! stopped or ran past its deadline is ended at once and never given another case, and its
//! failure reads as a supervisor started for that case alone would give it. The pool's last step,
//! [`close_idle`], ends the rest before the group's retirement is checked.

mod exchange;

use super::wire::{self, Order};
use super::{CLEANUP, Finished, OPENED, Opened, Request, WORKER, finished, stopped};
use crate::process::capture::ByteBudget;
use crate::process::owned;
use exchange::{Exchange, Trouble};
use fastgate_base::reaper;
use fastgate_base::sync::lock;
use rustix::event::{PollFd, PollFlags, Timespec, poll};
use std::io;
use std::net::Shutdown;
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// Supervisors with no case, each with no child left.
static IDLE: Mutex<Vec<Supervisor>> = Mutex::new(Vec::new());

struct Supervisor {
    child: Option<Child>,
    control: UnixStream,
}

impl Supervisor {
    fn start() -> io::Result<Self> {
        let (control, theirs) = UnixStream::pair()?;
        let mut command = Command::new(std::env::current_exe()?);
        command
            .arg(WORKER)
            .stdin(Stdio::from(OwnedFd::from(theirs)))
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        fastgate_base::trace::record_child_process();
        let child = owned::launching(|| reaper::spawn(&mut command))?;
        Ok(Self {
            child: Some(child),
            control,
        })
    }

    /// Whether it ended while it had no case, so it cannot take one.
    fn ended(&self) -> bool {
        use rustix::process::{Pid, WaitId, waitid};
        self.child
            .as_ref()
            .and_then(|child| Pid::from_raw(child.id() as i32))
            .is_none_or(|pid| !matches!(waitid(WaitId::Pid(pid), reaper::OBSERVE_EXIT), Ok(None)))
    }

    /// Closes the control socket, which a supervisor reads as the end between cases and as a stop
    /// during one; it then retires its case's tree and exits.
    fn close(&self) {
        let _ = self.control.shutdown(Shutdown::Both);
    }

    /// Stops its case as [`Supervisor::close`] does, but leaves the socket open the other way, so
    /// the supervisor can still say why it gave the case up.
    fn stop(&self) {
        let _ = self.control.shutdown(Shutdown::Write);
    }

    /// Waits the cleanup time for it to exit, then reaps it, killing it first if it is still
    /// there, and gives the status it ended with. Only reaping proves it gone.
    fn retire(&mut self) -> Result<Option<ExitStatus>, String> {
        let Some(child) = self.child.take() else {
            return Ok(None);
        };
        self.close();
        wait_exit(&child, CLEANUP);
        owned::reap_status(child).map(Some)
    }
}

impl Drop for Supervisor {
    fn drop(&mut self) {
        if self.retire().is_err() {
            owned::block_launches();
        }
    }
}

fn wait_exit(child: &Child, within: Duration) {
    use rustix::process::{Pid, PidfdFlags, pidfd_open};
    let Some(fd) =
        Pid::from_raw(child.id() as i32).and_then(|pid| pidfd_open(pid, PidfdFlags::empty()).ok())
    else {
        return;
    };
    let end = Instant::now() + within;
    loop {
        let left = end.saturating_duration_since(Instant::now());
        let Ok(timeout) = Timespec::try_from(left) else {
            return;
        };
        match poll(&mut [PollFd::new(&fd, PollFlags::IN)], Some(&timeout)) {
            Err(rustix::io::Errno::INTR) if !left.is_zero() => {}
            _ => return,
        }
    }
}

/// Ends every supervisor with no case. Called once every case of the pool has ended.
pub(super) fn close_idle() -> Result<(), String> {
    let mut idle = std::mem::take(&mut *lock(&IDLE));
    for supervisor in &idle {
        supervisor.close();
    }
    idle.iter_mut()
        .map(|supervisor| supervisor.retire().map(drop))
        .fold(Ok(()), Result::and)
}

fn take() -> io::Result<Supervisor> {
    loop {
        let Some(supervisor) = lock(&IDLE).pop() else {
            return Supervisor::start();
        };
        if !supervisor.ended() {
            return Ok(supervisor);
        }
    }
}

pub(super) fn run(request: Request<'_>) -> io::Result<Finished> {
    let limit = Instant::now()
        .checked_add(request.cap)
        .and_then(|end| end.checked_add(request.grace))
        .and_then(|end| end.checked_add(CLEANUP))
        .ok_or_else(|| io::Error::other("case timeout overflow"))?;
    let record = request.record.map(|_| request.evidence.join(OPENED));
    let (mut supervisor, stdout, stderr) = {
        let _start = fastgate_base::trace::agg_span("case_start");
        let supervisor = take()?;
        let (stdout, stdout_write) = std::io::pipe()?;
        let (stderr, stderr_write) = std::io::pipe()?;
        let order = Order {
            cap: request.cap,
            grace: request.grace,
            isolated: request.isolated,
            removed: request.removed,
            cwd: request.cwd,
            argv: request.argv,
            environment: request.environment,
            record: record.as_deref().zip(request.record),
        };
        fastgate_base::trace::record_child_process();
        // On any error the supervisor is dropped, which stops its case and retires it.
        owned::launching(|| {
            wire::send_case(
                &supervisor.control,
                &order,
                stdout_write.into(),
                stderr_write.into(),
            )
        })?;
        (supervisor, stdout, stderr)
    };
    let mut exchange = Exchange::new([stdout, stderr], ByteBudget::new(request.max_output));
    let outcome = {
        let _run = fastgate_base::trace::agg_span("case_run");
        exchange.run(&supervisor.control, limit, request.stop)
    };
    match outcome {
        Ok(outcome) => {
            lock(&IDLE).push(supervisor);
            let [stdout, stderr] = exchange.captured;
            Ok(Finished {
                opened: record.map(|file| opened(&file)),
                ..finished(outcome, stdout, stderr)
            })
        }
        Err(Trouble::Stopped) => Err(stopped()),
        Err(Trouble::Failed(error)) => Err(error),
        Err(Trouble::Unproved) => Err(exchange.unproved(&mut supervisor)),
    }
}

/// Reads and removes what the supervisor wrote of a case: what the case opened, or why nothing was
/// recorded.
fn opened(file: &Path) -> Result<Opened, String> {
    let bytes = std::fs::read(file).map_err(|why| format!("the record of a case is lost ({why})"));
    let _ = std::fs::remove_file(file);
    match bytes?.split_first() {
        Some((b'+', record)) => Opened::decode(record).map_err(|why| why.to_string()),
        Some((b'-', why)) => Err(String::from_utf8_lossy(why).into_owned()),
        _ => Err("the record of a case is broken".into()),
    }
}
