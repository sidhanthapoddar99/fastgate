//! What would start: a run that has not joined the queue yet, and the waiting runs if a running one
//! had fewer threads.

use super::{Caller, Queue, plan, waiting_with};
use crate::disk::ProbeSet;
use crate::store::Scan;
use fastgate_schedule::model::{Machine, Ticket};
use fastgate_schedule::request::Request;
use fastgate_schedule::schedule::{self, Live, Patience, Verdict};

impl Queue {
    /// Whether `req` would start if it joined the queue now, as the last of those that wait. It takes
    /// no place there, and nothing is written but the CPU sampler's readings.
    pub fn starts_now(&self, req: Request) -> fastgate_diag::Result<bool> {
        let mut own = self.ticket(req, None)?;
        own.seq = u64::MAX;
        let admission = self.store.admission()?;
        let mut scan = self.store.scan()?;
        scan.require_complete()?;
        let tickets = waiting_with(&own, &scan);
        self.store.sample_child_rooms(&mut scan, &tickets);
        let machine = self.looked(&admission, &mut scan)?;
        drop(admission);
        let disk = ProbeSet::observe(tickets.iter().filter_map(|ticket| ticket.disk.as_ref()));
        let caller = Caller {
            run: &own.run,
            patience: Patience::None,
        };
        let plan = plan::plan_for(&self.limits, &machine, &scan, tickets, Some(caller), &disk)?;
        Ok(matches!(
            plan.verdict(&own.run),
            Some(Verdict::Granted { .. })
        ))
    }

    /// Those of `waiting` that would start once `own` holds only `threads`. One that waits for
    /// memory, a lock or a machine to itself gains nothing from them, nor does one that needs more
    /// threads than that leaves.
    pub(crate) fn served_beside(
        &self,
        machine: &Machine,
        leases: &[Live],
        (own, threads): (&Live, u32),
        waiting: &[Ticket],
    ) -> Vec<Ticket> {
        if waiting.is_empty() {
            return Vec::new();
        }
        // The measured CPU is that of the threads `own` still holds, so this plans by the ledger.
        let then = Machine {
            busy_threads: schedule::outside_threads(machine, own, leases).into(),
            cpu_window_ms: None,
            ..machine.clone()
        };
        let registration = own.lease.ticket.registration();
        let leases = leases.iter().cloned().map(|mut live| {
            live.cpu_threads = None;
            if live.lease.ticket.registration() == registration {
                live.lease.grant.threads = threads;
                live.remaining_threads = None;
            }
            live
        });
        let scan = Scan {
            leases: leases.collect(),
            ..Scan::default()
        };
        // A full disk holds every start back alike and is not read under this lock.
        let tickets = waiting.iter().cloned().map(|mut ticket| {
            ticket.disk = None;
            ticket
        });
        let disk = ProbeSet::observe([]);
        let plan = plan::plan_for(&self.limits, &then, &scan, tickets.collect(), None, &disk);
        let Ok(plan) = plan else {
            return Vec::new();
        };
        let starts =
            |ticket: &&Ticket| matches!(plan.verdict(&ticket.run), Some(Verdict::Granted { .. }));
        waiting.iter().filter(starts).cloned().collect()
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use crate::{Probe, Queue, Store};
    use fastgate_base::amount::Amount;
    use fastgate_schedule::model::Machine;
    use fastgate_schedule::request::{Request, Wait};
    use fastgate_schedule::{Limits, model::Ask};
    use std::path::Path;

    const GIB: u64 = 1 << 30;

    fn queue(dir: &Path) -> Queue {
        let limits = Limits {
            reserve_cpu: Amount::Count(0),
            ..Limits::fixture(1)
        };
        let mut queue = Queue::new(Store::at(&dir.join("queue")).expect("store"), limits);
        queue.probe = Probe::Fixed(Machine::fixed(8, 64 * GIB, 64 * GIB));
        queue.cgroups.clear();
        queue
    }

    #[test]
    fn a_run_starts_now_when_threads_and_memory_are_left_for_it() {
        let dir = tempfile::tempdir().expect("temp");
        let queue = queue(dir.path());
        let asks = |threads, memory| Request::fixture("asks", threads, memory);
        let starts = |asks: Request| queue.starts_now(asks).expect("a queue");
        assert!(starts(asks(8, 32 * GIB)));
        let held = queue.admit(Request::fixture("held", 6, 40 * GIB), Wait::No, &mut |_| {});
        let held = held.expect("a grant");
        assert!(starts(asks(2, GIB)));
        assert!(!starts(asks(3, GIB)), "no third thread is free");
        assert!(!starts(asks(1, 40 * GIB)), "the memory is taken");
        // It takes what is free of what it can use.
        let some = Ask {
            threads_min: 1,
            ..Ask::resources(8, GIB)
        };
        let mut wide = asks(8, GIB);
        wide.ask = some;
        assert!(starts(wide));
        drop(held);
        let scan = queue.store.scan().expect("scan");
        assert!(scan.tickets.is_empty(), "the question leaves no ticket");
    }

    #[test]
    fn a_disk_takes_what_leaves_its_free_space() {
        let dir = tempfile::tempdir_in("/var/tmp").expect("temp");
        let queue = queue(dir.path());
        assert_eq!(queue.disk_takes(dir.path(), 0), Some(true));
        assert_eq!(queue.disk_takes(dir.path(), u64::MAX), Some(false));
        let in_ram = queue.disk_takes(Path::new("/dev/shm"), u64::MAX);
        assert_eq!(in_ram, Some(true));
        // Nothing says which disk this is, so nobody may say that it is full.
        let lost = dir.path().join("lost");
        std::os::unix::fs::symlink(dir.path().join("nowhere"), &lost).expect("a link");
        assert_eq!(queue.disk_takes(&lost, 0), None);
    }
}
