//! A release runs outside the admission lock. Keep the ticket alive
//! until the current stop has journaled a definite result.
use super::{
    Duration, Instant, Pending, Queue, Reason, Result, TicketFile, WaitFor, cancelled, internal,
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
            Reason::Lock { name } | Reason::Slot { name, .. } => name.hash(&mut hash),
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
        let released = heartbeat(&pending.file, || {
            reclaim(&self.store, home, &pending.ticket, reason, &check)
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
