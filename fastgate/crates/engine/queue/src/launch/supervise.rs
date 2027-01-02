//! After spawn, the launcher monitors the floor and the entire run tree until it has ended.
//! A supervision failure takes precedence over any later direct-child status.

mod ending;
mod pressure;

use super::ack::AckFile;
use super::launcher::{Call, Resources, Tree};
use super::{GRACE, POLL, budget_kill};
use crate::machine::handoff::{OwnerLife, Payload, WaitEvent, wait_child_or_owner};
use crate::machine::procs;
use crate::machine::units::signal::{Polite, Tree as Held, group_tree};
use crate::machine::witness::GroupWitness;
use crate::scope::{FailedScope, Slice, SliceMemory};
use crate::store::Store;
use fastgate_exec::isolation::stop::{StopPlan, StopReason};
use pressure::SlicePressure;
use std::process::ExitStatus;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

fn temp_pause(walk: Duration) -> Duration {
    POLL.max(walk * 4)
}

#[test]
fn a_temp_walk_gets_at_most_one_fifth_of_the_supervisors_time() {
    for (walk, pause) in [(0, 100), (24, 100), (25, 100), (26, 104), (80, 320)] {
        assert_eq!(
            temp_pause(Duration::from_millis(walk)),
            Duration::from_millis(pause)
        );
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn run(
    call: &Call,
    store: &Store,
    child: &mut Payload,
    ack: &mut AckFile,
    [asked, at_once]: [&AtomicBool; 2],
    mut resources: Resources,
    owner: Option<OwnerLife>,
    trouble: Option<String>,
) -> i32 {
    let witness = resources.witness.take();
    let mut supervisor = Supervisor {
        call,
        store,
        child,
        ack,
        asked,
        at_once,
        polite: Polite::default(),
        resources,
        owner,
        troubled: false,
        pressure: SlicePressure::Clear,
        next_temp: Instant::now(),
        elected: None,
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
    /// Whether the user wants no clean-up any more.
    at_once: &'a AtomicBool,
    polite: Polite,
    resources: Resources,
    owner: Option<OwnerLife>,
    troubled: bool,
    pressure: SlicePressure,
    next_temp: Instant,
    /// Why the machine's memory ended this run. The queue's own record of it can be missing.
    elected: Option<String>,
    witness: Option<GroupWitness>,
}

impl Supervisor<'_> {
    fn run(mut self) -> i32 {
        // The stop, once the end was asked for.
        let mut ending: Option<StopPlan> = None;
        let mut exited: Option<Instant> = None;
        let pidfd = match procs::pin(self.child.id()) {
            Ok(fd) => Some(fd),
            Err(why) => {
                self.trouble(&why);
                self.end_now(&mut ending, StopReason::Trouble);
                None
            }
        };
        loop {
            let owner_gone = self.wait_for_exit(pidfd.as_ref(), ending.is_none(), &mut exited);
            if owner_gone && ending.is_none() {
                self.note("retired owner gone");
                self.end_now(&mut ending, StopReason::OwnerGone);
            }
            if ending.is_none() {
                // Always take a final sample, even after an expensive walk.
                if let Some(at) = exited {
                    self.next_temp = at;
                }
                self.end_if_asked(&mut ending);
            }
            if let Some(at) = exited
                && self.descendants_gone(at, &mut ending)
            {
                return self.finish(ending);
            }
            self.refresh_group_identity(&mut ending);
            if let Some(code) = self.escalate(&mut ending) {
                return code;
            }
        }
    }

    /// Before the leader exits, notice its exit or its owner's death. After it exits, wait one
    /// poll. Returns `true` when the foreground starter or test owner died.
    fn wait_for_exit(
        &mut self,
        pidfd: Option<&procs::Pinned>,
        watch_owner: bool,
        exited: &mut Option<Instant>,
    ) -> bool {
        if exited.is_some() {
            fastgate_base::trace::record_poll_wakeup();
            std::thread::sleep(POLL);
            return false;
        }
        match self.child_or_owner(pidfd, watch_owner) {
            WaitEvent::ChildExited => {
                *exited = Some(Instant::now());
                false
            }
            WaitEvent::OwnerGone => true,
            WaitEvent::OwnerWatchError(why) => {
                // Report the watch error without stopping a live run: an OS failure in the
                // exit watcher does not prove the starter died.
                self.trouble(&why);
                self.owner = None;
                false
            }
            WaitEvent::Timeout => false,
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
    /// after the grace is ended.
    fn descendants_gone(&mut self, at: Instant, ending: &mut Option<StopPlan>) -> bool {
        match self.others() {
            Ok(0) => return true,
            Ok(n) if ending.is_none() && at.elapsed() >= GRACE => {
                self.note(&format!("left {n}"));
                self.end_now(ending, StopReason::Leftovers);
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

    fn child_or_owner(&mut self, pidfd: Option<&procs::Pinned>, watch_owner: bool) -> WaitEvent {
        let owner = watch_owner.then_some(self.owner.as_ref()).flatten();
        if let Some(fd) = pidfd {
            match wait_child_or_owner(fd, owner, POLL) {
                Ok(event) => return event,
                Err(why) => {
                    self.trouble(&why);
                    self.asked.store(true, Ordering::Relaxed);
                }
            }
        }
        fastgate_base::trace::record_poll_wakeup();
        std::thread::sleep(POLL);
        match self.child.try_wait() {
            Ok(Some(_)) => WaitEvent::ChildExited,
            Ok(None) => WaitEvent::Timeout,
            Err(e) => {
                self.trouble(&format!("the command could not be waited for: {e}"));
                WaitEvent::Timeout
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

    /// Memory retirement takes priority over a regular, graceful cancellation.
    fn why_end(&mut self) -> Result<Option<StopReason>, String> {
        if let Some(watch) = &self.call.watch
            && let Some(why) = self
                .store
                .memory_stop(&self.call.registration, watch)
                .map_err(|d| d.cause)?
        {
            self.elected = Some(why);
            return Ok(Some(StopReason::OverLimit));
        }
        if let Tree::Slice(dir) = &self.call.tree
            && let Some(why) = self.pressure.sample(dir, self.call.watch.as_ref())?
        {
            self.note(&format!("retired {why}"));
            return Ok(Some(StopReason::OverLimit));
        }
        // Leave every other watch on its original clock.
        let now = Instant::now();
        if let Some(temp) = &mut self.resources.temp
            && now >= self.next_temp
        {
            let over = temp
                .sample()
                .map_err(|e| format!("tmpfs use could not be measured: {e}"))?;
            let end = Instant::now();
            self.next_temp = end + temp_pause(end.duration_since(now));
            if let Some(why) = over {
                self.note(&format!("retired {why}"));
                return Ok(Some(StopReason::OverLimit));
            }
        }
        if self.check_write_cap(false)? {
            return Ok(Some(StopReason::OverLimit));
        }
        if self.asked()
            || self
                .store
                .cancelled(&self.call.registration)
                .map_err(|d| d.cause)?
        {
            return Ok(Some(StopReason::Cancel));
        }
        Ok(None)
    }

    fn check_write_cap(&mut self, final_read: bool) -> Result<bool, String> {
        let Some(meter) = &self.resources.write_cap else {
            return Ok(false);
        };
        if let Some(why) = meter.exceeded(
            self.resources.units.as_ref().map(|[slice, _]| slice),
            (!final_read).then_some(self.child),
        )? {
            self.resources.write_cap = None;
            self.note(&format!("retired {why}"));
            return Ok(true);
        }
        Ok(false)
    }

    /// The run's tree, when this launcher leads one; a command inside an enclosing run has none.
    fn tree(&self) -> Option<Held<'_>> {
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
        crate::machine::units::signal::others(tree)
    }

    fn asked(&self) -> bool {
        self.asked.load(Ordering::Relaxed) || self.at_once.load(Ordering::Relaxed)
    }

    fn finish(mut self, ending: Option<StopPlan>) -> i32 {
        let status = match self.child.wait() {
            Ok(status) => status,
            Err(e) => {
                self.trouble(&format!("the command could not be reaped: {e}"));
                return 3;
            }
        };
        // Clearing leftovers preserves the payload's exit status. A child
        // can flush writes on SIGTERM after regular sampling has stopped.
        if ending.is_none_or(|plan| plan.reason() == StopReason::Leftovers)
            && let Err(why) = self.check_write_cap(true)
        {
            self.trouble(&why);
        }
        if let Some(mut temp) = self.resources.temp.take() {
            if !status.success() || ending.is_some() {
                temp.final_recipes();
            }
            match temp.finish() {
                Ok(Some(usage)) => self.note(&usage.line()),
                Ok(None) => {}
                // Every process of the run has ended, so its result stands. The claim stays too, and
                // the next launch of this queue sweeps what is left.
                Err(e) => {
                    eprintln!("fastgate: private RAM temporary space could not be cleaned: {e}")
                }
            }
        }
        self.resources.folder = None;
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
            Ok(committed) => {
                if let Some(why) = committed.or(self.elected.take()) {
                    self.note(&format!("retired {why}"));
                }
            }
            Err(d) => self.trouble(&d.cause),
        }
        if let Some(why) = crate::machine::handoff::ledger_trouble(self.child) {
            self.note(&format!("ledger-warn {why}"));
        }
        // The last retirement read wins, and a kill at the budget is the most exact cause.
        if let Some(why) = crate::machine::handoff::policed_kill(self.child).map(budget_kill) {
            self.note(&format!("retired {why}"));
        }
        match self.store.cancelled(&self.call.registration) {
            Ok(cancelled) if cancelled || self.asked() => self.note("interrupted"),
            Ok(_) => {}
            Err(d) => self.trouble(&d.cause),
        }
        // The tree was seen empty before this finish. Where the run's unit keeps a proof of that,
        // readers of the record need not wait out a grace once this launcher exits; a proof that
        // could not be written leaves them that grace, so its failure is no trouble.
        let ledger = crate::machine::witness::witness_file(&self.call.ack);
        let _ = crate::machine::handoff::note_empty(self.child, &ledger);
        if self.ack.end(status, memory.as_ref()).is_err() {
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
