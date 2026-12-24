//! Cases of a pool on long-lived supervisors: one supervisor for each case that runs at once,
//! taken when a case starts and given back when it ends cleanly, so each runs one case at a time.
//! The parent gives every case its own stdout and stderr pipes and reads them itself while the
//! case runs, with the supervisor's answer on the control socket. A supervisor that failed, was
//! stopped or ran past its deadline is ended at once and never given another case, and its
//! failure reads as a supervisor started for that case alone would give it. The pool's last step,
//! [`close_idle`], ends the rest before the group's retirement is checked.

mod exchange;
pub(super) mod wrapped;

use super::wire::{self, Order};
use super::{CLEANUP, Finished, Request, WORKER, finished, stopped};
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
use std::process::{Child, ExitStatus, Stdio};
use std::sync::Mutex;
use std::time::{Duration, Instant};
use wrapped::Setting;

/// Supervisors with no case, each with no child left, the one that waits longest first.
static IDLE: Mutex<Vec<Supervisor>> = Mutex::new(Vec::new());

/// The most supervisors under a wrap that wait for a case. A target of many packages has a setting
/// for each, and the pool must not hold one more process for every package it is done with.
const MOST_WRAPPED: usize = 64;

struct Supervisor {
    child: Option<Child>,
    control: UnixStream,
    /// What its cases inherit from it, when it started under a wrap.
    setting: Option<Setting>,
}

impl Supervisor {
    fn start() -> io::Result<Self> {
        let (control, theirs) = UnixStream::pair()?;
        let mut command = super::transport::clean_supervisor()?;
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
            setting: None,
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
        self.retire_by(Instant::now() + CLEANUP)
    }

    /// [`Supervisor::retire`], waiting for its exit only until `end`.
    fn retire_by(&mut self, end: Instant) -> Result<Option<ExitStatus>, String> {
        let Some(child) = self.child.take() else {
            return Ok(None);
        };
        self.close();
        wait_exit(&child, end.saturating_duration_since(Instant::now()));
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

/// A supervisor for the case: one under its wrap where the wrap can carry one, else a plain one,
/// which starts the wrap with the case.
fn take(request: &Request<'_>) -> io::Result<Supervisor> {
    if let Some(setting) = Setting::of(request) {
        if let Some(supervisor) = waiting(Some(&setting)) {
            return Ok(supervisor);
        }
        if let Some(supervisor) = setting.start(request)? {
            return Ok(supervisor);
        }
    }
    waiting(None).map_or_else(Supervisor::start, Ok)
}

/// The supervisor of this setting that had a case last.
fn waiting(setting: Option<&Setting>) -> Option<Supervisor> {
    loop {
        let supervisor = {
            let mut idle = lock(&IDLE);
            let at = idle
                .iter()
                .rposition(|supervisor| supervisor.setting.as_ref() == setting)?;
            idle.remove(at)
        };
        if !supervisor.ended() {
            return Some(supervisor);
        }
    }
}

/// Keeps a supervisor for the next case, and ends the one that waits longest under a wrap when
/// there are too many.
fn give_back(supervisor: Supervisor) {
    let surplus = {
        let mut idle = lock(&IDLE);
        idle.push(supervisor);
        let mut wrapped = idle
            .iter()
            .enumerate()
            .filter(|(_, one)| one.setting.is_some());
        let oldest = wrapped.next().map(|(at, _)| at);
        let many = wrapped.count() >= MOST_WRAPPED;
        oldest.filter(|_| many).map(|at| idle.remove(at))
    };
    drop(surplus);
}

/// Runs one case on a supervisor of the pool. Apart from the result, whether every process the
/// case started is shown gone: before the case was sent, or by the supervisor's own answer.
pub(super) fn run(request: Request<'_>) -> (io::Result<Finished>, bool) {
    let supervisor = match take(&request) {
        Ok(supervisor) => supervisor,
        // Nothing of the case was sent.
        Err(why) => return (Err(why), true),
    };
    let limit = Instant::now()
        .checked_add(request.cap)
        .and_then(|end| end.checked_add(request.grace))
        .and_then(|end| end.checked_add(CLEANUP));
    let Some(limit) = limit else {
        return (Err(io::Error::other("case timeout overflow")), true);
    };
    let (mut supervisor, stdout, stderr) = match send(&request, supervisor) {
        Ok(sent) => sent,
        Err((why, retired)) => return (Err(why), retired),
    };
    let mut exchange = Exchange::new([stdout, stderr], ByteBudget::new(request.max_output));
    let outcome = {
        let _run = fastgate_base::trace::agg_span("case_run");
        exchange.run(&supervisor.control, limit, request.stop)
    };
    let error = match outcome {
        Ok(outcome) => {
            give_back(supervisor);
            let [stdout, stderr] = exchange.captured;
            return (Ok(finished(outcome, stdout, stderr)), true);
        }
        Err(Trouble::Stopped) => Some(stopped()),
        Err(Trouble::Failed(error)) => Some(error),
        Err(Trouble::Unproved) => None,
    };
    let (unproved, retired) = exchange.unproved(&mut supervisor);
    (Err(error.unwrap_or(unproved)), retired)
}

type Sent = (Supervisor, std::io::PipeReader, std::io::PipeReader);

/// Sends the supervisor the case. An error says whether the case was not yet sent, so
/// that nothing of it can run.
fn send(request: &Request<'_>, supervisor: Supervisor) -> Result<Sent, (io::Error, bool)> {
    let _start = fastgate_base::trace::agg_span("case_start");
    let unsent = |why| (why, true);
    let (stdout, stdout_write) = std::io::pipe().map_err(unsent)?;
    let (stderr, stderr_write) = std::io::pipe().map_err(unsent)?;
    let order = Order {
        cap: request.cap,
        grace: request.grace,
        isolated: request.isolated,
        removed: request.removed,
        cwd: request.cwd,
        argv: request.argv,
        environment: request.environment,
    };
    let order = match supervisor.setting {
        None => order,
        // The case inherits all the rest, as the wrap left it.
        Some(_) => Order {
            isolated: false,
            removed: &[],
            cwd: Path::new(""),
            argv: &request.argv[request.wrap..],
            environment: &[],
            ..order
        },
    };
    fastgate_base::trace::record_child_process();
    // On an error the supervisor is dropped, which stops its case and retires it, but a case it
    // may have received is not shown gone.
    owned::launching(|| {
        // The supervisor ran already, and starts the case now.
        fastgate_base::started::count();
        wire::send_case(
            &supervisor.control,
            &order,
            stdout_write.into(),
            stderr_write.into(),
        )
    })
    .map_err(|why| (why, false))?;
    Ok((supervisor, stdout, stderr))
}
