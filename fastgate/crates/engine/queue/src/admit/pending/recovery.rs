//! A release runs outside the admission lock. Keep the ticket alive
//! until the current stop has journaled a definite result.
use super::{
    Duration, Instant, Patience, Pending, Queue, Reason, Result, TicketFile, WaitFor, cancelled,
    internal,
};

impl Pending {
    pub(super) fn recovery_due(&mut self, cause: &Reason, waits: bool) -> bool {
        use std::hash::{DefaultHasher, Hash, Hasher};
        let Some(inventory) = self.inventory else {
            return false;
        };
        let mut hash = DefaultHasher::new();
        inventory.hash(&mut hash);
        std::mem::discriminant(cause).hash(&mut hash);
        match cause {
            Reason::Slot { name, .. } => name.hash(&mut hash),
            Reason::Cgroup { dir, .. } => dir.hash(&mut hash),
            Reason::ShareMemory { checkout, .. } => checkout.hash(&mut hash),
            Reason::BehindAlone { run } => run.hash(&mut hash),
            _ => {}
        }
        let key = hash.finish();
        // A process tree can retire without changing its lease. A
        // contended collector may also have released a read-only lock.
        if self.tried.is_some_and(|(last, at)| {
            last == key && (!waits || at.elapsed() < Duration::from_secs(1))
        }) {
            return false;
        }
        self.tried = Some((key, Instant::now()));
        true
    }
}

impl Queue {
    // Cleanup has its own bounded retirement and journal window. Never
    // inherit the waiting ticket's I/O deadline once a stop has begun.
    pub(super) fn reclaim(
        &self,
        pending: &mut Pending,
        waiting: WaitFor<'_>,
        reason: &Reason,
    ) -> Result<()> {
        let Some((home, reclaim)) = &self.reclaim_services else {
            return Ok(());
        };
        let check = || {
            let run = &pending.ticket.run;
            waiting.check(run)?;
            if self.store.cancelled(&pending.ticket.registration())? {
                return Err(cancelled(run));
            }
            pending.file.touch()
        };
        check()?;
        let not_ended = &mut pending.not_ended;
        let released = heartbeat(&pending.file, || {
            reclaim(
                &self.store,
                home,
                &pending.ticket,
                reason,
                not_ended,
                &check,
            )
        })?;
        if released {
            pending.tried = None;
        } else if let Some((_, last)) = &mut pending.tried {
            *last = Instant::now();
        }
        // Return to the outer attempt even on failure. A release may
        // have changed the disk, the waiter order or the grants.
        check()
    }
}

fn heartbeat(file: &TicketFile, work: impl FnOnce() -> Result<bool>) -> Result<bool> {
    use std::sync::mpsc;
    let (done, signal) = mpsc::channel::<()>();
    std::thread::scope(|scope| {
        let pulse = std::thread::Builder::new()
            .name("cleanup-ticket".into())
            .spawn_scoped(scope, move || {
                let interval = Duration::from_millis(crate::store::STALL_MS / 2);
                while let Err(mpsc::RecvTimeoutError::Timeout) = signal.recv_timeout(interval) {
                    file.touch()?;
                }
                Ok::<_, Box<fastgate_diag::Diagnostic>>(())
            })
            .map_err(|e| internal(&e.to_string()))?;
        let result = work();
        drop(done);
        pulse
            .join()
            .map_err(|_| internal("cleanup ticket refresh failed"))??;
        result
    })
}

impl Queue {
    /// Only an already verified release gets this path. It never queues.
    /// Publish the grant and the recovery scope together under admission. `parent` is the cgroup
    /// that the commands run in, where the platform has one.
    pub(crate) fn grant_cleanup(
        &self,
        mut req: super::Request,
        area: &std::path::Path,
        parent: Option<&std::path::Path>,
    ) -> Result<crate::Lease> {
        use fastgate_schedule::model;
        let start = Instant::now();
        let checkout = std::mem::replace(&mut req.worktree, area.to_owned());
        let mut ticket = self.ticket(req, None)?;
        // The commands run in the sealed recovery area. The original project and checkout are charged.
        ticket.who.worktree = checkout;
        // A cleanup writes next to nothing and gives space back, so a low disk never holds it up.
        ticket.disk = None;
        let around = |dir: &std::path::Path| {
            std::iter::once(dir.to_owned()).chain(crate::machine::cgroup::ancestors(dir))
        };
        for dir in parent.into_iter().flat_map(around) {
            if !ticket.bounds.contains(&dir) {
                ticket.bounds.push(dir);
            }
        }
        ticket.needs.push(model::SERVICE_RELEASE.into());
        {
            let guard = self.store.admission()?;
            self.register(&guard, &ticket.run)?;
            ticket.seq = self.store.next_seq(&guard)?;
        }
        ticket.ledger_root = Some(self.store.root_id().to_owned());
        ticket.registered_tick = crate::clock::boot_ms();
        ticket.asked_at_ms = fastgate_base::time::now_ms();
        let pending = self.store.stage_cleanup_owner(&ticket)?;
        let disk = crate::disk::ProbeSet::observe(ticket.disk.iter());
        let guard = self.store.admission()?;
        self.register(&guard, &ticket.run)?;
        let (_, plan, machine, _) =
            self.plan_with(&guard, &ticket, (Patience::None, false, false), &disk)?;
        let (threads, memory, reserve, reason) = match plan.verdict(&ticket.run).cloned() {
            Some(super::Verdict::Granted {
                start,
                threads,
                memory,
                reserve,
                ..
            }) => (threads, memory, reserve, start),
            Some(super::Verdict::Waits { reason, place }) => {
                return Err(super::would_wait(
                    &ticket.run,
                    place,
                    &fastgate_schedule::reason::reason_text(&reason),
                ));
            }
            None => return Err(internal("release has no admission verdict")),
        };
        let kept = self.limits.budget(&machine)?.kept();
        let lease = super::Offer {
            start: reason,
            ticket,
            threads,
            memory,
            kept,
            unsplit: None,
            reserve,
        }
        .record(self.store.next_seq(&guard)?);
        let file = pending.commit(&guard, &lease)?;
        drop(guard);
        Ok(crate::Lease::held(
            self,
            lease,
            file,
            start.elapsed(),
            reserve.floor,
        ))
    }
}
