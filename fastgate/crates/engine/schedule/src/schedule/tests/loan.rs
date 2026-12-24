//! What a live run may borrow beside the memory of its own.

use super::*;

/// A run on six of eight threads that asked for 4 GiB and got 12.
fn gate() -> Live {
    let mut ticket = ticket("gate", "p", Class::Suite, (1, 6), 4, 1);
    ticket.policy.kept = budget(&small(32, 32)).kept();
    ticket.ask.grow = Some(crate::model::Growth {
        per_thread: 2 * GIB,
        most: 24 * GIB,
        ..Default::default()
    });
    ticket.ask = ticket.ask.granted(12 * GIB);
    let mut gate = live(ticket, 6);
    gate.lease.grant.memory = 12 * GIB;
    gate.memory_now = Some(2 * GIB);
    gate
}

fn small(total: u64, available: u64) -> Machine {
    Machine::fixed(8, total * GIB, available * GIB)
}

/// The bytes that `own` may borrow of 100 GiB, in half GiB.
fn lent(m: &Machine, own: &Live, peers: &[Live], bounds: &[Bound]) -> u64 {
    let mut leases = peers.to_vec();
    leases.push(own.clone());
    live_loan(m, &leases, (own, 2 * GIB), bounds, 100 * GIB) * 2 / GIB
}

#[test]
fn a_loan_is_half_of_what_is_free_and_leaves_the_next_run_its_ask() {
    let own = gate();
    // The budget is 25.6 GiB, so 13.6 are free beside the run.
    assert_eq!(lent(&small(32, 30), &own, &[], &[]), 13);
    // The machine has 4.5 GiB above its floor beside the run, and the next one needs 4.
    assert_eq!(lent(&small(32, 16), &own, &[], &[]), 1);
    assert_eq!(lent(&small(32, 15), &own, &[], &[]), 0);
    let mut peer = live(ticket("peer", "q", Class::Suite, (1, 1), 8, 2), 1);
    peer.memory_now = None;
    // Of the 5.6 GiB beside both, the next run needs 4.
    assert_eq!(lent(&small(32, 30), &own, &[peer], &[]), 3);
    assert_eq!(lent(&pressed(small(32, 30)), &own, &[], &[]), 13);
    let short = small(128, 30);
    assert!(lent(&short, &own, &[], &[]) > 0);
    assert_eq!(lent(&pressed(short), &own, &[], &[]), 0);
    let bound = |gib| Bound {
        dir: PathBuf::from("/sys/fs/cgroup/user.slice/capped.slice"),
        read: Ok(CgroupMemory {
            max: gib * GIB,
            used: 0,
        }),
    };
    assert_eq!(lent(&small(32, 30), &own, &[], &[bound(16)]), 4);
    let mut capped = own.clone();
    capped.lease.ticket.cap.memory = Some(12 * GIB);
    assert_eq!(lent(&small(32, 30), &capped, &[], &[]), 0, "its share");
    let mut fixed = own;
    fixed.lease.ticket.ask.grow = None;
    assert_eq!(
        lent(&small(32, 30), &fixed, &[], &[]),
        0,
        "no limit of its own"
    );
}

/// The run has all it may borrow when another one like it comes, which starts at once wherever it did
/// without the loan.
#[test]
fn a_run_starts_beside_a_loan_wherever_it_started_without_one() {
    let mut lent_somewhere = 0;
    for total in 16..64 {
        for available in 8..=total {
            let mut m = small(total, available);
            (m.cpu_window_ms, m.busy_threads) = (Some(5_000), 1.0);
            let mut own = gate();
            own.lease.ticket.policy.kept = budget(&m).kept();
            own.cpu_threads = Some(1.0);
            let mut next = own.lease.ticket.clone();
            next.run = fastgate_base::RunId::new("next").unwrap();
            (next.seq, next.registered_tick) = (2, 2);
            next.ask.memory = 4 * GIB;
            let starts = |own: &Live| {
                let plan = run(&m, std::slice::from_ref(own), vec![next.clone()]);
                !super::growth::grants(&plan).is_empty()
            };
            let before = starts(&own);
            let leases = [own.clone()];
            let loan = live_loan(&m, &leases, (&own, 0), &[], 100 * GIB);
            own.promised = Some(own.lease.grant.memory + loan);
            assert_eq!(starts(&own), before, "{total} {available} {loan}");
            lent_somewhere += u32::from(loan > 0 && before);
        }
    }
    assert!(lent_somewhere > 100, "{lent_somewhere}");
}
