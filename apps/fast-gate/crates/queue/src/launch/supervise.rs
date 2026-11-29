//! After spawn, the launcher monitors the floor and the entire run tree until it has ended.
//! A supervision failure takes precedence over any later direct-child status.

use super::ack::AckFile;
use super::launcher::{Call, Tree};
use super::{GRACE, POLL, Watch};
use crate::machine::{group, members, procs};
use rustix::process::{Pid, Signal};
use std::os::unix::process::ExitStatusExt;
use std::process::{Child, ExitStatus};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

pub(super) fn run(
    call: &Call,
    child: &mut Child,
    ack: &mut AckFile,
    asked: &AtomicBool,
    unknown: bool,
) -> i32 {
    let mut supervisor = Supervisor {
        call,
        child,
        ack,
        asked,
        troubled: false,
    };
    if unknown {
        supervisor.trouble("the spawned command's identity could not be recorded");
        asked.store(true, Ordering::Relaxed);
    }
    supervisor.run()
}

/// The launcher's watch over a started command.
struct Supervisor<'a> {
    call: &'a Call,
    child: &'a mut Child,
    ack: &'a mut AckFile,
    asked: &'a AtomicBool,
    troubled: bool,
}

impl Supervisor<'_> {
    fn run(mut self) -> i32 {
        // When the end was asked for, and whether SIGKILL has gone out.
        let mut ending: Option<(Instant, bool)> = None;
        let mut exited: Option<Instant> = None;
        let pidfd = match procs::pin(self.child.id()) {
            Ok(fd) => Some(fd),
            Err(why) => {
                self.trouble(&why);
                self.end_now(&mut ending, None);
                None
            }
        };
        loop {
            if exited.is_some() {
                std::thread::sleep(POLL);
            } else if self.child_exited(pidfd.as_ref()) {
                exited = Some(Instant::now());
            }
            if ending.is_none() {
                match self.why_end() {
                    Ok(Some(retire)) => self.end_now(&mut ending, retire.as_deref()),
                    Ok(None) => {}
                    Err(why) => {
                        self.trouble(&why);
                        self.end_now(&mut ending, None);
                    }
                }
            }
            if let Some(at) = exited {
                match self.others() {
                    Ok(0) => return self.finish(),
                    Ok(n) if ending.is_none() && at.elapsed() > GRACE => {
                        let _ = self.ack.line(&format!("left {n}"));
                        self.end_now(&mut ending, None);
                    }
                    Ok(_) => {}
                    Err(why) => {
                        self.trouble(&why);
                        if ending.is_none() {
                            self.end_now(&mut ending, None);
                        }
                    }
                }
            }
            match ending {
                Some((at, false)) if at.elapsed() > GRACE => {
                    self.signal(Signal::KILL);
                    ending = Some((at, true));
                }
                Some((at, true)) if at.elapsed() > GRACE * 2 => {
                    self.trouble("the run could not be verified gone after SIGKILL");
                    return 3;
                }
                _ => {}
            }
        }
    }

    fn child_exited(&mut self, pidfd: Option<&rustix::fd::OwnedFd>) -> bool {
        if let Some(fd) = pidfd {
            return procs::exited_within(fd, POLL);
        }
        std::thread::sleep(POLL);
        match self.child.try_wait() {
            Ok(status) => status.is_some(),
            Err(e) => {
                self.trouble(&format!("the command could not be waited for: {e}"));
                false
            }
        }
    }

    fn trouble(&mut self, why: &str) {
        if !self.troubled {
            let _ = self.ack.line(&format!("trouble {why}"));
        }
        self.troubled = true;
    }

    fn end_now(&mut self, ending: &mut Option<(Instant, bool)>, retire: Option<&str>) {
        if let Some(why) = retire {
            let _ = self.ack.line(&format!("retired {why}"));
        }
        self.signal(Signal::TERM);
        *ending = Some((Instant::now(), false));
    }

    /// Why the run must end now: `Some(None)` for a cancel or a signal, `Some(Some(why))` when the
    /// floor broke, `None` to go on.
    fn why_end(&self) -> Result<Option<Option<String>>, String> {
        if self.asked.load(Ordering::Relaxed) {
            return Ok(Some(None));
        }
        match crate::bounded_io::text(&self.call.cancel) {
            Ok(_) => return Ok(Some(None)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(format!("the cancel mark could not be read: {e}")),
        }
        Ok(self.call.watch.as_ref().and_then(Watch::breached).map(Some))
    }

    /// How many live processes of the run are left besides the launcher and its exited command.
    fn others(&self) -> Result<usize, String> {
        let ours = match &self.call.tree {
            Tree::Slice(dir) => members::members(dir)?,
            Tree::Group => group::members()?,
            Tree::Child => return Ok(0),
        };
        let me = std::process::id();
        let child = self.child.id();
        Ok(ours.into_iter().filter(|p| *p != me && *p != child).count())
    }

    /// Signals the verified tree. Signal failures take precedence over later exit status.
    fn signal(&mut self, sig: Signal) {
        let me = std::process::id();
        let sent = match &self.call.tree {
            Tree::Slice(dir) => members::signal(dir, sig, Some(me)).map(drop),
            Tree::Group => group::signal(sig),
            Tree::Child => signal_child(self.child.id(), sig),
        };
        if let Err(why) = sent {
            self.trouble(&format!("the run could not be signalled: {why}"));
        }
    }

    fn finish(mut self) -> i32 {
        let status = match self.child.wait() {
            Ok(status) => status,
            Err(e) => {
                self.trouble(&format!("the command could not be reaped: {e}"));
                return 3;
            }
        };
        if self
            .ack
            .line(&format!("end {}", status.into_raw()))
            .is_err()
            || self.troubled
        {
            return 3;
        }
        exit_code(status)
    }
}

fn signal_child(pid: u32, sig: Signal) -> Result<(), String> {
    // The command is this process's child and is not reaped yet.
    let p = Pid::from_raw(pid as i32).ok_or_else(|| "the command has no process ID".to_owned())?;
    match rustix::process::kill_process(p, sig) {
        Ok(()) | Err(rustix::io::Errno::SRCH) => Ok(()),
        Err(e) => Err(e.to_string()),
    }
}

pub(super) fn exit_code(status: ExitStatus) -> i32 {
    status
        .code()
        .unwrap_or_else(|| 128 + status.signal().unwrap_or(0))
}
