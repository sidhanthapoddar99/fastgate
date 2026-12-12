//! After spawn, the launcher monitors the floor and the entire run tree until it has ended.
//! A supervision failure takes precedence over any later direct-child status.

mod live;
mod pressure;

use super::ack::AckFile;
use super::launcher::{Call, Resources, Tree};
use super::{GRACE, POLL, PayloadTiming, budget_kill};
use crate::machine::handoff::Payload;
use crate::machine::procs::{self, Signal};
use crate::machine::witness::GroupWitness;
use crate::scope::{FailedScope, Slice, SliceMemory};
use crate::store::Store;
use fastgate_base::deadline::MonotonicDeadline;
use fastgate_exec::isolation::stop::{StopEvent, StopPlan, StopReason, StopSent, StopStep};
pub(super) use live::LiveWatch;
use pressure::SlicePressure;
use std::process::ExitStatus;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

pub(super) fn run(
    call: &Call,
    store: &Store,
    child: &mut Payload,
    ack: &mut AckFile,
    asked: &AtomicBool,
    mut resources: Resources,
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
    let witness = resources.witness.take();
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
        witness,
    };
    if let Some(why) = trouble {
        supervisor.trouble(&why);
        asked.store(true, Ordering::Relaxed);
    } else if let Some(meter) = &supervisor.resources.write_cap
        && !supervisor.record_note(&format!("write-cap {}", meter.mode()))
    {
        asked.store(true, Ordering::Relaxed);
    }
    supervisor.run()
}

/// The launcher's watch over a started command.
struct Supervisor<'a> {
    call: &'a Call,
    store: &'a Store,
    child: &'a mut Payload,
    ack: &'a mut AckFile,
    asked: &'a AtomicBool,
    resources: Resources,
    released: MonotonicDeadline,
    live: Option<LiveWatch>,
    troubled: bool,
    pressure: SlicePressure,
    witness: Option<GroupWitness>,
}

impl Supervisor<'_> {
    fn run(mut self) -> i32 {
        // The stop, once the end was asked for.
        let mut ending: Option<StopPlan> = None;
        let mut exited: Option<(Instant, MonotonicDeadline)> = None;
        let grace = self.grace();
        let pidfd = match procs::pin(self.child.id()) {
            Ok(fd) => Some(fd),
            Err(why) => {
                self.trouble(&why);
                self.end_now(&mut ending, StopReason::Trouble);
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
                return self.finish(stamp, ending.is_none());
            }
            self.refresh_group_identity(&mut ending);
            if let Some(code) = self.escalate(&mut ending) {
                return code;
            }
        }
    }

    /// A live cutoff uses the capture's own descendant grace. Other launches use the queue's grace.
    fn grace(&self) -> Duration {
        if self.call.live_cutoff().is_some() {
            fastgate_exec::process::capture::GRACE
        } else {
            GRACE
        }
    }

    /// Before the leader exits, notice its exit and stamp it, and end the run at once when the
    /// exit came after a live cutoff. After it exits, wait one poll, shortened under a live
    /// cutoff so the grace ends on time.
    fn wait_for_exit(
        &mut self,
        pidfd: Option<&procs::Pinned>,
        exited: &mut Option<(Instant, MonotonicDeadline)>,
        ending: &mut Option<StopPlan>,
        grace: Duration,
    ) {
        let cutoff = self.call.live_cutoff();
        if let Some((at, _)) = *exited {
            let sleep = if ending.is_none() && cutoff.is_some() {
                POLL.min(grace.saturating_sub(at.elapsed()))
            } else {
                POLL
            };
            fastgate_base::trace::record_poll_wakeup();
            std::thread::sleep(sleep);
        } else if self.child_exited(pidfd) {
            let stamp = self.observe_exit();
            *exited = Some((stamp.instant().unwrap_or_else(Instant::now), stamp));
            if ending.is_none() && cutoff.is_some_and(|cutoff| stamp >= cutoff) {
                self.end_now(ending, StopReason::Cutoff);
            }
        }
    }

    fn end_if_asked(&mut self, ending: &mut Option<StopPlan>) {
        match self.why_end() {
            Ok(Some(reason)) => self.end_now(ending, reason),
            Ok(None) => {}
            Err(why) => {
                self.trouble(&why);
                self.end_now(ending, StopReason::Trouble);
            }
        }
    }

    /// After the leader exited: true once no other process is left. A descendant still there
    /// after the grace is ended, with SIGKILL under a live cutoff and SIGTERM otherwise.
    fn descendants_gone(
        &mut self,
        at: Instant,
        ending: &mut Option<StopPlan>,
        grace: Duration,
    ) -> bool {
        match self.others() {
            Ok(0) => return true,
            Ok(n) if ending.is_none() && at.elapsed() >= grace => {
                self.note(&format!("left {n}"));
                let live = self.call.live_cutoff().is_some();
                let reason = if live {
                    StopReason::Cutoff
                } else {
                    StopReason::Leftovers
                };
                self.end_now(ending, reason);
            }
            Ok(_) => {}
            Err(why) => {
                self.trouble(&why);
                if ending.is_none() {
                    self.end_now(ending, StopReason::Trouble);
                }
            }
        }
        false
    }

    /// Once the end was asked for: SIGKILL after the grace, and exit 3 when the run still could
    /// not be verified gone after twice the grace.
    fn escalate(&mut self, ending: &mut Option<StopPlan>) -> Option<i32> {
        let plan = (*ending)?;
        let tick = StopEvent::Tick {
            now: Instant::now(),
            grace: GRACE,
        };
        let Ok(next) = plan.advance(tick) else {
            return None;
        };
        *ending = Some(next);
        match (plan, next) {
            (StopPlan::PoliteSent { .. }, StopPlan::HardSent { .. }) => self.signal(Signal::KILL),
            (_, StopPlan::Unkillable { .. }) => {
                self.trouble("the run could not be verified gone after SIGKILL");
                return Some(3);
            }
            (_, StopPlan::HardSent { .. }) if self.call.tree != Tree::Child => {
                self.signal(Signal::KILL)
            }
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

    fn refresh_group_identity(&mut self, ending: &mut Option<StopPlan>) {
        if self.call.tree != Tree::Group || !crate::machine::handoff::GROUP_WITNESS {
            return;
        }
        let refreshed = match &mut self.witness {
            Some(witness) => witness.refresh(self.child.id()),
            None => Err("the group witness was never begun".into()),
        };
        if let Err(why) = refreshed {
            self.trouble(&why);
            if ending.is_none() {
                self.end_now(ending, StopReason::Trouble);
            }
        }
    }

    fn child_exited(&mut self, pidfd: Option<&procs::Pinned>) -> bool {
        if let Some(fd) = pidfd {
            match procs::exited_within(fd, POLL) {
                Ok(exited) => return exited,
                Err(why) => {
                    self.trouble(&why);
                    self.asked.store(true, Ordering::Relaxed);
                }
            }
        }
        fastgate_base::trace::record_poll_wakeup();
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

    /// Sends the first step of a stop for `reason` and starts the stop's clock.
    fn end_now(&mut self, ending: &mut Option<StopPlan>, reason: StopReason) {
        let step = reason.first();
        self.signal(match step {
            StopStep::Polite => Signal::TERM,
            StopStep::Hard => Signal::KILL,
        });
        let sent = StopEvent::Sent(StopSent::Sent(step));
        *ending = Some(
            StopPlan::ask(reason, Instant::now())
                .advance(sent)
                .expect("a stop's own first step is a legal move"),
        );
    }

    /// Memory retirement takes priority over a regular, graceful cancellation.
    fn why_end(&mut self) -> Result<Option<StopReason>, String> {
        if let Some(watch) = &self.call.watch
            && self
                .store
                .memory_stop(&self.call.registration, watch)
                .map_err(|d| d.cause)?
                .is_some()
        {
            return Ok(Some(StopReason::OverLimit));
        }
        if let Tree::Slice(dir) = &self.call.tree
            && let Some(why) = self.pressure.sample(dir)?
        {
            self.note(&format!("retired {why}"));
            return Ok(Some(StopReason::OverLimit));
        }
        if let Some(temp) = &mut self.resources.temp {
            let over = temp
                .sample()
                .map_err(|e| format!("tmpfs use could not be measured: {e}"))?;
            if let Some(why) = over {
                self.note(&format!("retired {why}"));
                return Ok(Some(StopReason::OverLimit));
            }
        }
        if self.check_write_cap()? {
            return Ok(Some(StopReason::OverLimit));
        }
        if self.asked.load(Ordering::Relaxed)
            || self
                .store
                .cancelled(&self.call.registration)
                .map_err(|d| d.cause)?
        {
            return Ok(Some(StopReason::Cancel));
        }
        Ok(None)
    }

    fn check_write_cap(&mut self) -> Result<bool, String> {
        let Some(meter) = &self.resources.write_cap else {
            return Ok(false);
        };
        if let Some(why) = meter.exceeded(self.resources.units.as_ref().map(|[slice, _]| slice))? {
            self.resources.write_cap = None;
            self.note(&format!("retired {why}"));
            return Ok(true);
        }
        Ok(false)
    }

    /// The run's tree, when this launcher leads one; a command inside an enclosing run has none.
    fn tree(&self) -> Option<crate::machine::units::signal::Tree<'_>> {
        use crate::machine::units::signal::{Tree as Held, group_tree};
        match &self.call.tree {
            Tree::Slice(dir) => Some(Held::Slice(dir)),
            Tree::Group => group_tree(self.child),
            Tree::Child => None,
        }
    }

    /// How many live processes of the run are left besides the launcher and its exited command.
    fn others(&self) -> Result<usize, String> {
        let Some(tree) = self.tree() else {
            return Ok(0);
        };
        crate::machine::units::signal::others(tree, self.child.id())
    }

    /// Signals the verified tree. Signal failures take precedence over later exit status.
    fn signal(&mut self, sig: Signal) {
        let sent = match self.tree() {
            Some(tree) => crate::machine::units::signal::send(tree, sig),
            None => match self.child.try_wait() {
                Ok(Some(_)) => Ok(()),
                Ok(None) => crate::machine::handoff::signal_child(self.child, sig)
                    .map_err(|e| e.to_string()),
                Err(e) => Err(e.to_string()),
            },
        };
        if let Err(why) = sent {
            self.trouble(&format!("the run could not be signalled: {why}"));
        }
    }

    fn finish(mut self, exited: MonotonicDeadline, natural_end: bool) -> i32 {
        let status = match self.child.wait() {
            Ok(status) => status,
            Err(e) => {
                self.trouble(&format!("the command could not be reaped: {e}"));
                return 3;
            }
        };
        if natural_end && let Err(why) = self.check_write_cap() {
            self.trouble(&why);
        }
        if let Some(temp) = self.resources.temp.take() {
            match temp.finish().map(|usage| usage.line()) {
                Ok(Some(line)) => self.note(&line),
                Ok(None) => {}
                Err(e) => self.trouble(&format!(
                    "private RAM temporary space could not be cleaned: {e}"
                )),
            }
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
        // The last retirement read wins, and a kill at the budget is the most exact cause.
        if let Some(why) = crate::machine::handoff::policed_kill(self.child).map(budget_kill) {
            self.note(&format!("retired {why}"));
        }
        match self.store.cancelled(&self.call.registration) {
            Ok(cancelled) if cancelled || self.asked.load(Ordering::Relaxed) => {
                self.note("interrupted")
            }
            Ok(_) => {}
            Err(d) => self.trouble(&d.cause),
        }
        // The tree was seen empty before this finish. Where the run's unit keeps a proof of that,
        // readers of the record need not wait out a grace once this launcher exits; a proof that
        // could not be written leaves them that grace, so its failure is no trouble.
        let ledger = crate::machine::witness::witness_file(&self.call.ack);
        let _ = crate::machine::handoff::note_empty(self.child, &ledger);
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
        .unwrap_or_else(|| 128 + crate::machine::procs::ending_signal(status).unwrap_or(0))
}
