//! After spawn, the launcher monitors the floor and the entire run tree until it has ended.
//! A supervision failure takes precedence over any later direct-child status.

mod live;
mod pressure;

use super::ack::AckFile;
use super::launcher::{Call, Resources, Tree};
use super::{GRACE, POLL, PayloadTiming};
use crate::bounded_io::MonotonicDeadline;
use crate::machine::{group, group::GroupWitness, members, procs};
use crate::scope::{FailedScope, Slice, SliceMemory};
use crate::store::Store;
pub(super) use live::LiveWatch;
use pressure::SlicePressure;
use rustix::process::Signal;
use std::os::unix::process::ExitStatusExt;
use std::process::{Child, ExitStatus};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

pub(super) fn run(
    call: &Call,
    store: &Store,
    child: &mut Child,
    ack: &mut AckFile,
    asked: &AtomicBool,
    resources: Resources,
    (released, live, trouble): (
        MonotonicDeadline,
        Result<Option<LiveWatch>, String>,
        Option<String>,
    ),
) -> i32 {
    let (live, trouble) = match live {
        Ok(live) => (live, trouble),
        Err(error) => (None, trouble.or(Some(error))),
    };
    let mut supervisor = Supervisor {
        call,
        store,
        child,
        ack,
        asked,
        resources,
        released,
        live,
        troubled: false,
        pressure: SlicePressure::Clear,
        witness: GroupWitness::new(&call.ack),
    };
    if let Some(why) = trouble {
        supervisor.trouble(&why);
        asked.store(true, Ordering::Relaxed);
    }
    supervisor.run()
}

/// The launcher's watch over a started command.
struct Supervisor<'a> {
    call: &'a Call,
    store: &'a Store,
    child: &'a mut Child,
    ack: &'a mut AckFile,
    asked: &'a AtomicBool,
    resources: Resources,
    released: MonotonicDeadline,
    live: Option<LiveWatch>,
    troubled: bool,
    pressure: SlicePressure,
    witness: GroupWitness,
}

impl Supervisor<'_> {
    fn run(mut self) -> i32 {
        // When the end was asked for, and whether SIGKILL has gone out.
        let mut ending: Option<(Instant, bool)> = None;
        let mut exited: Option<(Instant, MonotonicDeadline)> = None;
        let grace = self.grace();
        let pidfd = match procs::pin(self.child.id()) {
            Ok(fd) => Some(fd),
            Err(why) => {
                self.trouble(&why);
                self.end_now(&mut ending, Signal::TERM);
                None
            }
        };
        loop {
            self.wait_for_exit(pidfd.as_ref(), &mut exited, &mut ending, grace);
            if ending.is_none() {
                self.end_if_asked(&mut ending);
            }
            if let Some((at, stamp)) = exited
                && self.descendants_gone(at, &mut ending, grace)
            {
                return self.finish(stamp);
            }
            self.refresh_group_identity(&mut ending);
            if let Some(code) = self.escalate(&mut ending) {
                return code;
            }
        }
    }

    /// A live cutoff gives an on-time body the capture's own descendant grace, so the lane and
    /// the owned scope judge the same run alike; other launches keep the queue's grace.
    fn grace(&self) -> Duration {
        if self.call.live_cutoff().is_some() {
            fastgate_process::process::capture::GRACE
        } else {
            GRACE
        }
    }

    /// Before the leader exits, notice its exit and stamp it, and end the run at once when the
    /// exit came after a live cutoff. After it exits, wait one poll, shortened under a live
    /// cutoff so the grace ends on time.
    fn wait_for_exit(
        &mut self,
        pidfd: Option<&rustix::fd::OwnedFd>,
        exited: &mut Option<(Instant, MonotonicDeadline)>,
        ending: &mut Option<(Instant, bool)>,
        grace: Duration,
    ) {
        let cutoff = self.call.live_cutoff();
        if let Some((at, _)) = *exited {
            let sleep = if ending.is_none() && cutoff.is_some() {
                POLL.min(grace.saturating_sub(at.elapsed()))
            } else {
                POLL
            };
            std::thread::sleep(sleep);
        } else if self.child_exited(pidfd) {
            let stamp = self.observe_exit();
            *exited = Some((stamp.instant().unwrap_or_else(Instant::now), stamp));
            if ending.is_none() && cutoff.is_some_and(|cutoff| stamp >= cutoff) {
                self.end_now(ending, Signal::KILL);
            }
        }
    }

    fn end_if_asked(&mut self, ending: &mut Option<(Instant, bool)>) {
        match self.why_end() {
            Ok(Some(signal)) => self.end_now(ending, signal),
            Ok(None) => {}
            Err(why) => {
                self.trouble(&why);
                self.end_now(ending, Signal::TERM);
            }
        }
    }

    /// After the leader exited: true once no other process is left. A descendant still there
    /// after the grace is ended, with SIGKILL under a live cutoff and SIGTERM otherwise.
    fn descendants_gone(
        &mut self,
        at: Instant,
        ending: &mut Option<(Instant, bool)>,
        grace: Duration,
    ) -> bool {
        match self.others() {
            Ok(0) => return true,
            Ok(n) if ending.is_none() && at.elapsed() >= grace => {
                self.note(&format!("left {n}"));
                let live = self.call.live_cutoff().is_some();
                let signal = if live { Signal::KILL } else { Signal::TERM };
                self.end_now(ending, signal);
            }
            Ok(_) => {}
            Err(why) => {
                self.trouble(&why);
                if ending.is_none() {
                    self.end_now(ending, Signal::TERM);
                }
            }
        }
        false
    }

    /// Once the end was asked for: SIGKILL after the grace, and exit 3 when the run still could
    /// not be verified gone after twice the grace.
    fn escalate(&mut self, ending: &mut Option<(Instant, bool)>) -> Option<i32> {
        match *ending {
            Some((at, false)) if at.elapsed() > GRACE => {
                self.signal(Signal::KILL);
                *ending = Some((at, true));
            }
            Some((at, true)) if at.elapsed() > GRACE * 2 => {
                self.trouble("the run could not be verified gone after SIGKILL");
                return Some(3);
            }
            Some((_, true)) if self.call.tree != Tree::Child => self.signal(Signal::KILL),
            _ => {}
        }
        None
    }

    fn observe_exit(&mut self) -> MonotonicDeadline {
        if let Some(live) = self.live.take() {
            match live.observed_exit() {
                Ok(exit) => return exit,
                Err(why) => self.trouble(&why),
            }
        }
        MonotonicDeadline::after(Duration::ZERO).expect("monotonic clock")
    }

    fn refresh_group_identity(&mut self, ending: &mut Option<(Instant, bool)>) {
        if self.call.tree == Tree::Group
            && let Err(why) = self.witness.refresh(self.child.id())
        {
            self.trouble(&why);
            if ending.is_none() {
                self.end_now(ending, Signal::TERM);
            }
        }
    }

    fn child_exited(&mut self, pidfd: Option<&rustix::fd::OwnedFd>) -> bool {
        if let Some(fd) = pidfd {
            match procs::exited_within(fd, POLL) {
                Ok(exited) => return exited,
                Err(why) => {
                    self.trouble(&why);
                    self.asked.store(true, Ordering::Relaxed);
                }
            }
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

    fn note(&mut self, event: &str) {
        self.record_note(event);
    }

    fn record_note(&mut self, event: &str) -> bool {
        if let Err(e) = self.ack.line(event) {
            self.trouble(&format!("the supervisor could not record its result: {e}"));
            return false;
        }
        true
    }

    fn end_now(&mut self, ending: &mut Option<(Instant, bool)>, signal: Signal) {
        self.signal(signal);
        *ending = Some((Instant::now(), signal == Signal::KILL));
    }

    /// Memory retirement takes priority over a regular, graceful cancellation.
    fn why_end(&mut self) -> Result<Option<Signal>, String> {
        if let Some(watch) = &self.call.watch
            && self
                .store
                .memory_stop(&self.call.registration, watch)
                .map_err(|d| d.cause)?
                .is_some()
        {
            return Ok(Some(Signal::KILL));
        }
        if let Tree::Slice(dir) = &self.call.tree
            && let Some(why) = self.pressure.sample(dir)?
        {
            self.note(&format!("retired {why}"));
            return Ok(Some(Signal::KILL));
        }
        if let Some(temp) = &mut self.resources.temp {
            let over = temp
                .sample()
                .map_err(|e| format!("tmpfs use could not be measured: {e}"))?;
            if let Some(why) = over {
                self.note(&format!("retired {why}"));
                return Ok(Some(Signal::KILL));
            }
        }
        if let Some(output) = &mut self.resources.output
            && let Err(why) = output.sample()
        {
            self.note(&format!("retired {why}"));
            return Ok(Some(Signal::KILL));
        }
        if self.asked.load(Ordering::Relaxed)
            || self
                .store
                .cancelled(&self.call.registration)
                .map_err(|d| d.cause)?
        {
            let speculative = self
                .store
                .read_lease(&self.store.lease_path(&self.call.registration.run))
                .is_ok_and(|record| {
                    record.is_some_and(|lease| {
                        lease.ticket.who.class == crate::model::Class::Speculative
                            && lease.ticket.registration() == self.call.registration
                    })
                });
            return Ok(Some(if speculative {
                Signal::KILL
            } else {
                Signal::TERM
            }));
        }
        Ok(None)
    }

    /// How many live processes of the run are left besides the launcher and its exited command.
    fn others(&self) -> Result<usize, String> {
        let ours = match &self.call.tree {
            Tree::Slice(dir) => members::members(dir)?,
            Tree::Group => group::members(self.child.id())?.into_keys().collect(),
            Tree::Child => return Ok(0),
        };
        let me = std::process::id();
        let child = self.child.id();
        Ok(ours.into_iter().filter(|p| *p != me && *p != child).count())
    }

    /// Signals the verified tree. Signal failures take precedence over later exit status.
    fn signal(&mut self, sig: Signal) {
        let sent = match &self.call.tree {
            Tree::Slice(dir) => live::signal_slice(dir, sig),
            Tree::Group => group::signal(self.child.id(), sig),
            Tree::Child => match self.child.try_wait() {
                Ok(Some(_)) => Ok(()),
                Ok(None) => fastgate_process::client::signal_child(self.child, sig)
                    .map_err(|e| e.to_string()),
                Err(e) => Err(e.to_string()),
            },
        };
        if let Err(why) = sent {
            self.trouble(&format!("the run could not be signalled: {why}"));
        }
    }

    fn finish(mut self, exited: MonotonicDeadline) -> i32 {
        let status = match self.child.wait() {
            Ok(status) => status,
            Err(e) => {
                self.trouble(&format!("the command could not be reaped: {e}"));
                return 3;
            }
        };
        if let Some(temp) = self.resources.temp.take() {
            match temp
                .finish()
                .and_then(|usage| usage.line().map_err(Into::into))
            {
                Ok(line) => self.note(&line),
                Err(e) => self.trouble(&format!(
                    "private RAM temporary space could not be cleaned: {e}"
                )),
            }
        }
        if self.call.tree != Tree::Child
            && let Err(fault) = self.store.verify_output_inputs(
                &self.call.registration,
                crate::store::InputCheck::Retirement,
            )
        {
            self.note(&format!("retired {}", fault.cause));
        }
        if let Some(output) = self.resources.output.take()
            && let Err(why) = output.finish(self.store, &self.call.registration)
        {
            self.note(&format!("retired {why}"));
        }
        let (memory, failed_scope) = self.final_evidence(status);
        let admission = match self.store.admission() {
            Ok(a) => a,
            Err(d) => {
                self.trouble(&d.cause);
                return 3;
            }
        };
        // The election and this acknowledgement share the lock. A command that returned
        // successfully after election still could not run to an accepted end.
        match self.store.retirement_for(&self.call.registration) {
            Ok(Some(why)) => self.note(&format!("retired {why}")),
            Ok(None) => {}
            Err(d) => self.trouble(&d.cause),
        }
        match self.store.cancelled(&self.call.registration) {
            Ok(cancelled) if cancelled || self.asked.load(Ordering::Relaxed) => {
                self.note("interrupted")
            }
            Ok(_) => {}
            Err(d) => self.trouble(&d.cause),
        }
        let timing = PayloadTiming::new(self.released, exited);
        if self.ack.end(status, memory.as_ref(), Some(timing)).is_err() {
            return 3;
        }
        drop(admission);
        // The tree has been reaped and the terminal evidence is recorded even if the
        // supervisor had trouble elsewhere. Preserve the original exit verdict.
        if let Some(failed_scope) = failed_scope {
            failed_scope.reset();
        }
        if self.troubled { 3 } else { exit_code(status) }
    }

    fn final_evidence(&mut self, status: ExitStatus) -> (Option<SliceMemory>, Option<FailedScope>) {
        let Some([held, scope]) = self.resources.units.take() else {
            return (None, None);
        };
        let Tree::Slice(dir) = &self.call.tree else {
            self.trouble("memory evidence has no launcher slice");
            return (None, None);
        };
        let Some(slice) = Slice::from_dir(dir) else {
            self.trouble("memory evidence has an invalid launcher slice");
            return (None, None);
        };
        let baseline = if status.code() == Some(1) {
            self.resources.cap_baseline
        } else {
            [None; 2]
        };
        let evidence = held.final_evidence(&slice, &self.resources.scope_owner, &scope, baseline);
        self.record_kill_evidence(held.killed());
        let scope_recorded = self.record_kill_evidence(evidence.scope_kill);
        let failed_scope = evidence.failed_scope.filter(|_| scope_recorded);
        match evidence.memory {
            Ok(memory) => (Some(memory), failed_scope),
            Err(why) => {
                self.trouble(&why);
                (None, failed_scope)
            }
        }
    }

    fn record_kill_evidence(&mut self, evidence: Result<bool, String>) -> bool {
        match evidence {
            Ok(true) => self.record_note("retired systemd recorded an OOM kill in the run"),
            Ok(false) => true,
            Err(why) => {
                self.trouble(&why);
                false
            }
        }
    }
}

pub(super) fn exit_code(status: ExitStatus) -> i32 {
    status
        .code()
        .unwrap_or_else(|| 128 + status.signal().unwrap_or(0))
}
