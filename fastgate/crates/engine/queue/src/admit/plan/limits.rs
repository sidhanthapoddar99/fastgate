//! The memory limits above the waiters, and the part of their use that fastgate's own runs hold.

use super::{Bound, Ticket};
use crate::machine::cgroup;
use fastgate_schedule::schedule::Live;
use std::collections::BTreeMap;
use std::path::PathBuf;

/// Every cgroup that the waiters name, with its limit and its use, or `None` where it sets no limit.
pub(super) type Read = BTreeMap<PathBuf, Option<Bound>>;

/// The limits above `tickets`, and in each of `leases` what its slice held all the while they were
/// read. Most machines limit nothing, so there no slice is read.
pub(super) fn beside(tickets: &[Ticket], leases: &mut [Live]) -> Read {
    let limits = read(tickets);
    if limits.values().all(Option::is_none) {
        return limits;
    }
    let slices = leases.iter().map(|l| l.slice.as_deref());
    let (limits, held) = crate::probe::held_while(slices, cgroup::held, || read(tickets));
    for (live, held) in leases.iter_mut().zip(held) {
        live.in_limits = held;
    }
    limits
}

/// The cgroups above `ticket`'s run that limit its memory, as they are now, and in each of `leases`
/// what its slice held meanwhile.
pub(crate) fn above(ticket: &Ticket, leases: &mut [Live]) -> Vec<Bound> {
    let limits = beside(std::slice::from_ref(ticket), leases);
    limits.into_values().flatten().collect()
}

/// Reads the limit of every cgroup the tickets name, once each.
fn read(tickets: &[Ticket]) -> Read {
    let mut read = Read::new();
    for dir in tickets.iter().flat_map(|t| &t.bounds) {
        if read.contains_key(dir) {
            continue;
        }
        let bound = match cgroup::memory(dir) {
            Ok(None) => None,
            Ok(Some(m)) => Some(Bound {
                dir: dir.clone(),
                read: Ok(m),
            }),
            Err(d) => Some(Bound {
                dir: dir.clone(),
                read: Err(d.cause.clone()),
            }),
        };
        read.insert(dir.clone(), bound);
    }
    read
}

// Built on cgroup files, which a host without a cgroup tree reads none of.
#[cfg(all(test, target_os = "linux"))]
mod tests {
    use crate::{Probe, Queue, Store};
    use fastgate_diag::codes::queue as code;
    use fastgate_schedule::model::Machine;
    use fastgate_schedule::{Limits, Request, Wait};
    use std::path::Path;

    const GIB: u64 = 1 << 30;

    /// Writes what the kernel says of a cgroup that holds `anon` GiB of programs and `cache` GiB of
    /// files.
    fn holds(dir: &Path, anon: u64, cache: u64) {
        std::fs::create_dir_all(dir).expect("folder");
        let current = ((anon + cache) * GIB).to_string();
        std::fs::write(dir.join("memory.current"), current).expect("use");
        let stat = format!(
            "anon {}\nfile {}\nshmem 0\nactive_file 0\ninactive_file {}\nfile_mapped 0\n\
             unevictable 0\nfile_dirty 0\nfile_writeback 0\n",
            anon * GIB,
            cache * GIB,
            cache * GIB
        );
        std::fs::write(dir.join("memory.stat"), stat).expect("statistics");
        std::fs::write(dir.join("memory.low"), "0").unwrap();
        std::fs::write(dir.join("memory.min"), "0").unwrap();
    }

    /// A container of 16 GiB with nothing in it but a run of 7, which holds them all, 2 of them as
    /// file cache. 9 GiB are free for the next runs.
    #[test]
    fn slice_cache_under_a_live_grant_cannot_fund_it_twice() {
        let dir = tempfile::tempdir().expect("temp");
        let store = Store::at(&dir.path().join("queue")).expect("store");
        let mut queue = Queue::new(store, Limits::fixture(GIB));
        queue.scopes = false;
        queue.probe = Probe::Fixed(Machine::fixed(8, 64 * GIB, 64 * GIB));
        let container = dir.path().join("container");
        let slice = container.join("app-fastgate_big.slice");
        holds(&slice, 5, 2);
        holds(&container, 5, 2);
        let limit = |text: &str| std::fs::write(container.join("memory.max"), text).expect("limit");
        limit(&(16 * GIB).to_string());
        queue.cgroups = vec![container.clone()];
        let admit = |run: &str, gib: u64| {
            queue.admit(Request::fixture(run, 1, gib * GIB), Wait::No, &mut |_| {})
        };
        let place = |run: &crate::lease::Lease, slice: &Path| {
            let admission = queue.store.admission().expect("lock");
            let mut record = queue.store.launch_record(run.run()).unwrap().unwrap();
            record.slice_dir = Some(slice.to_path_buf());
            let written = queue.store.write_launch(&admission, run.run(), &record);
            written.expect("the run's slice");
        };
        drop(admit("first", 11).expect("two GiB of clean files can go"));
        let big = admit("big", 7).expect("9 GiB are free");
        assert_eq!(admit("early", 6).unwrap_err().code.id, code::WOULD_WAIT.id);
        place(&big, &slice);
        assert_eq!(admit("over", 10).unwrap_err().code.id, code::WOULD_WAIT.id);
        let next = admit("next", 6).expect("6 of the 9 GiB");
        // It holds none of its 6 GiB yet, so 3 are left.
        let refused = admit("last", 4).unwrap_err();
        assert!(refused.cause.contains("3.0 GiB"), "{}", refused.cause);
        admit("small", 3).expect("the last 3 GiB");
        drop(next);
        // The slice is gone, and nobody knows yet what the container still holds of it.
        std::fs::remove_dir_all(&slice).expect("ended");
        assert_eq!(admit("later", 6).unwrap_err().code.id, code::WOULD_WAIT.id);
    }
}
