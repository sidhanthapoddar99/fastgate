//! A kept service's pages are already missing from the host's available memory.
use super::*;
use fastgate_schedule::model::{Limits, Machine};
use fastgate_schedule::schedule::{Patience, Reason, Verdict, Waiter, plan};

const MIB: u64 = 1 << 20;
const GIB: u64 = 1024 * MIB;

fn kept(root: &Path, store: &Store) -> (Scan, Ticket) {
    let mut scan = Scan::default();
    let mut gate = Ticket::fixture("gate", 3, 104 * GIB / 10);
    for (id, limit, used) in [("a", 2560, 512), ("b", 768, 154), ("c", 768, 154)] {
        let mut service = kept_lease(id, "p", limit * MIB, None);
        let cid = id.repeat(64);
        write_cgroup(root, &cid, limit * MIB, used * MIB);
        let mut record = crate::store::LaunchRecord::admitted();
        record.containers = Some(vec![cid]);
        account_at(store, &mut service, &record, root, &mut scan);
        gate.ask
            .shared_memory
            .extend(service.ticket.ask.shared_memory.clone());
        gate.ask
            .services
            .extend(service.ticket.ask.services.clone());
        scan.leases.push(live(service));
    }
    (scan, gate)
}

fn offer(queue: &crate::Queue, scan: &mut Scan, mut ticket: Ticket) -> Verdict {
    let guard = queue.store.admission().unwrap();
    let machine = queue.looked(&guard, scan).unwrap();
    let budget = queue.limits.budget(&machine).unwrap();
    ticket.policy.kept = budget.kept();
    let next = Waiter {
        ticket,
        bounds: vec![],
        patience: Patience::None,
    };
    plan(&budget, &machine, &scan.leases, &[next], 0)
        .entries
        .remove(0)
        .1
}

#[test]
fn kept_pages_pay_down_the_promise_even_if_a_borrower_was_seen_first() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let store = Store::at(&root.join("queue")).unwrap();
    let (mut scan, gate) = kept(root, &store);
    let mut queue = crate::Queue::new(store, Limits::fixture(0));
    queue.limits = Limits::fixture(3 * GIB / 2);
    queue.limits.reserve_memory = Some(fastgate_base::amount::Amount::Count(29 * GIB / 10));
    queue.probe = crate::Probe::Fixed(Machine::fixed(16, 147 * GIB / 10, 112 * GIB / 10));

    // 6.4 extra + 4 promised + 1.5 floor exceeds 11.2 until the 820 MiB in use count.
    let verdict = offer(&queue, &mut scan, gate.clone());
    assert!(matches!(verdict, Verdict::Granted { .. }), "{verdict:?}");
    assert_eq!(scan.leases.iter().map(|l| l.held).sum::<u64>(), 820 * MIB);
    let mut borrower = gate.clone();
    borrower.run = RunId::new("first").unwrap();
    borrower.ask.memory = 5 * GIB;
    scan.leases.insert(0, live(Lease::fixture(borrower, 3)));
    let verdict = offer(&queue, &mut scan, gate);
    let Verdict::Waits {
        reason: Reason::Floor { charged, .. },
        ..
    } = verdict
    else {
        panic!("{verdict:?}");
    };
    assert_eq!(charged, 5 * GIB - 820 * MIB);
}

#[test]
fn missing_readings_pay_nothing_and_a_jump_pays_at_most_its_own_promise() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let store = Store::at(&root.join("queue")).unwrap();
    let (mut scan, gate) = kept(root, &store);
    let mut queue = crate::Queue::new(store, Limits::fixture(0));
    queue.probe = crate::Probe::Fixed(Machine::fixed(16, 16 * GIB, 7 * GIB));
    let lost = root.join(format!("system.slice/docker-{}.scope", "a".repeat(64)));
    std::fs::remove_file(lost.join("memory.stat")).unwrap();
    write_cgroup(root, &"b".repeat(64), 2 * GIB, 2 * GIB);
    let verdict = offer(&queue, &mut scan, gate);
    let Verdict::Waits {
        reason: Reason::Floor { charged, .. },
        ..
    } = verdict
    else {
        panic!("{verdict:?}");
    };
    assert_eq!(charged, 4 * GIB - (768 + 154) * MIB);
}
