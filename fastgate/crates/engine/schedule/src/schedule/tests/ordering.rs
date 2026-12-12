//! Who goes first across grants, and what a run that waits keeps from the runs after it: a
//! starved run's slots and locks, and conflicting lock claims by arrival.

use super::*;

const STARVED: u64 = 600_001;

fn waiter(t: Ticket) -> Waiter {
    Waiter {
        ticket: t,
        bounds: Vec::new(),
    }
}

fn plan_now(m: &Machine, leases: &[Live], waiters: Vec<Waiter>, now: u64) -> Plan {
    plan(&budget(m), m, leases, &waiters, at(now))
}

fn behind_starved(run: &str) -> Reason {
    Reason::BehindStarved {
        run: RunId::new(run).expect("id"),
    }
}

#[test]
fn a_waiters_own_floor_does_not_spend_the_other_waiters_only_thread() {
    use crate::model::{Kept, WaitingPolicy};
    let m = Machine::fixed(2, 64 * GIB, 61 * GIB);
    let mut strict = ticket("strict", "p", Class::Suite, (1, 1), 3, 0);
    strict.policy = Some(WaitingPolicy {
        kept: Kept {
            threads: 1,
            memory: 0,
            floor: 60 * GIB,
        },
        starve_after_ms: 100,
    });
    let lax = ticket("lax", "q", Class::Suite, (1, 1), 3, 1_100);
    let p = plan_now(&m, &[], vec![waiter(strict), waiter(lax)], 1_100);
    assert!(matches!(reason(&p, "strict"), Reason::Floor { .. }));
    assert_eq!(granted(&p), vec![("lax".into(), 1)], "{p:?}");
}

#[test]
fn a_run_passing_a_starved_run_takes_none_of_its_slots_or_locks() {
    let m = machine();
    let busy = [live(suite("x", "q", 0), 12)];
    let pg = |count| Slot {
        count,
        capacity: 10,
        per_thread: false,
    };
    let mut big = ticket("big", "p", Class::Suite, (16, 16), 1, 0);
    big.ask.slots.insert("db:pg".into(), pg(2));
    big.ask.locks.insert("schema".into(), LockMode::Shared);
    let mut slot = ticket("s", "r", Class::Edit, (1, 1), 1, STARVED - 1);
    slot.ask.slots.insert("db:pg".into(), pg(1));
    let mut lock = ticket("l", "r", Class::Edit, (1, 1), 1, STARVED - 1);
    lock.ask.locks.insert("schema".into(), LockMode::Shared);
    let ws = vec![waiter(big), waiter(slot), waiter(lock)];
    let p = plan_now(&m, &busy, ws, STARVED);
    assert_eq!(reason(&p, "s"), behind_starved("big"));
    assert!(
        matches!(
            reason(&p, "l"),
            Reason::BehindStarved { .. } | Reason::BehindLock { .. }
        ),
        "{p:?}"
    );
}

#[test]
fn a_starved_run_waiting_for_a_slot_keeps_what_frees_up() {
    let pg = |count| Slot {
        count,
        capacity: 3,
        per_thread: false,
    };
    let mut holder = suite("x", "q", 0);
    holder.ask.slots.insert("db:pg".into(), pg(2));
    let busy = [live(holder, 4)];
    let mut starved = ticket("old", "p", Class::Suite, (1, 1), 1, 0);
    starved.ask.slots.insert("db:pg".into(), pg(2));
    let mut late = ticket("late", "r", Class::Edit, (1, 1), 1, STARVED - 1);
    late.ask.slots.insert("db:pg".into(), pg(1));
    let ws = vec![waiter(starved), waiter(late)];
    let p = plan_now(&machine(), &busy, ws, STARVED);
    assert!(matches!(reason(&p, "old"), Reason::Slot { .. }));
    assert!(
        matches!(reason(&p, "late"), Reason::Slot { .. }),
        "the freed connection is kept for the starved run: {p:?}"
    );
}

#[test]
fn conflicting_lock_claims_go_in_the_order_they_arrived() {
    let m = machine();
    let busy = [live(suite("x", "q", 0), 20)];
    let mut writer = ticket("w", "p", Class::Suite, (8, 8), 1, 10);
    writer.seq = 1;
    writer
        .ask
        .locks
        .insert("schema".into(), LockMode::Exclusive);
    // The clock jumped back after the writer registered.
    let mut reader = ticket("r", "q", Class::Edit, (1, 1), 1, 5);
    reader.seq = 2;
    reader.ask.locks.insert("schema".into(), LockMode::Shared);
    let p = plan_now(&m, &busy, vec![waiter(writer), waiter(reader)], 1_000);
    assert!(matches!(reason(&p, "w"), Reason::Threads { .. }));
    let run = RunId::new("w").expect("id");
    let name = "schema".to_owned();
    assert_eq!(reason(&p, "r"), Reason::BehindLock { name, run });
}

#[test]
fn a_starved_run_that_freed_room_could_not_start_holds_back_no_one() {
    let m = machine();
    let pg = |count| Slot {
        count,
        capacity: 2,
        per_thread: false,
    };
    let mut holder = suite("x", "q", 0);
    holder.ask.slots.insert("db:pg".into(), pg(2));
    let busy = [live(holder, 4), live(suite("y", "q", 0), 12)];
    // Short of threads, and its slot full: holding the small suite back frees no connection.
    let mut slot = ticket("slot", "p", Class::Suite, (16, 16), 1, 0);
    slot.ask.slots.insert("db:pg".into(), pg(2));
    let small = ticket("small", "r", Class::Suite, (1, 1), 1, STARVED - 1);
    let p = plan_now(
        &m,
        &busy,
        vec![waiter(slot), waiter(small.clone())],
        STARVED,
    );
    assert!(
        matches!(reason(&p, "slot"), Reason::Threads { .. }),
        "{p:?}"
    );
    assert_eq!(granted(&p), vec![("small".into(), 1)], "{p:?}");
    // Wider than this admitter's whole budget, as a laxer admitter may have let it ask.
    let wide = ticket("wide", "p", Class::Suite, (26, 26), 1, 0);
    let p = plan_now(&m, &busy[1..], vec![waiter(wide), waiter(small)], STARVED);
    assert!(
        matches!(reason(&p, "wide"), Reason::Threads { .. }),
        "{p:?}"
    );
    assert_eq!(granted(&p), vec![("small".into(), 1)], "{p:?}");
}

#[test]
fn a_sole_run_can_take_its_claim_past_an_outside_waiter() {
    let m = machine();
    let mut owner = ticket("owner", "p", Class::Suite, (1, 1), 1, 0);
    owner.ask.alone = true;
    owner.seq = 1;
    let parent = owner.registration();
    let mut outside = ticket("outside", "q", Class::Suite, (1, 1), 1, 0);
    outside.seq = 2;
    outside
        .ask
        .locks
        .insert("schema".into(), LockMode::Exclusive);
    let mut nested = ticket("nested", "p", Class::Suite, (0, 0), 0, 0);
    nested.seq = 3;
    nested.parent = Some(parent);
    nested.ask.locks.insert("schema".into(), LockMode::Shared);
    let p = plan_now(
        &m,
        &[live(owner, 1)],
        vec![waiter(outside), waiter(nested)],
        1,
    );
    assert_eq!(granted(&p), vec![("nested".into(), 0)], "{p:?}");
}

#[test]
fn a_starved_outside_waiter_cannot_hold_a_slot_the_sole_run_needs() {
    let m = machine();
    let mut owner = ticket("owner", "p", Class::Suite, (1, 1), 1, 0);
    owner.ask.alone = true;
    owner.seq = 1;
    let slot = Slot {
        count: 1,
        capacity: 1,
        per_thread: false,
    };
    let mut outside = ticket("outside", "q", Class::Suite, (1, 1), 1, 0);
    outside.ask.slots.insert("db".into(), slot);
    let mut nested = ticket("nested", "p", Class::Suite, (0, 0), 0, STARVED);
    nested.parent = Some(owner.registration());
    nested.ask.slots.insert("db".into(), slot);
    let p = plan_now(
        &m,
        &[live(owner, 1)],
        vec![waiter(outside), waiter(nested)],
        STARVED,
    );
    assert_eq!(granted(&p), vec![("nested".into(), 0)], "{p:?}");
}

#[test]
fn a_cgroup_limited_waiter_cannot_keep_the_sole_runs_nested_slot() {
    let m = machine();
    let mut owner = ticket("owner", "p", Class::Suite, (1, 1), 1, 0);
    owner.ask.alone = true;
    let slot = Slot {
        count: 1,
        capacity: 1,
        per_thread: false,
    };
    let mut outside = ticket("outside", "q", Class::Suite, (1, 1), 1, 0);
    outside.ask.slots.insert("db".into(), slot);
    let mut outside = waiter(outside);
    outside.bounds.push(crate::schedule::Bound {
        dir: "/somewhere".into(),
        read: Err("temporarily unreadable".into()),
    });
    let mut nested = ticket("nested", "p", Class::Suite, (0, 0), 0, STARVED);
    nested.parent = Some(owner.registration());
    nested.ask.slots.insert("db".into(), slot);
    let p = plan_now(
        &m,
        &[live(owner, 1)],
        vec![outside, waiter(nested)],
        STARVED,
    );
    assert_eq!(granted(&p), vec![("nested".into(), 0)], "{p:?}");
}

#[test]
fn a_waiting_outside_claim_cannot_take_the_lock_its_parent_needs() {
    let m = machine();
    let available = budget(&m);
    let n = available.threads;
    let owner = ticket("owner", "p", Class::Suite, (n, n), 1, 0);
    let mut outside = ticket("outside", "q", Class::Suite, (1, 1), 1, 0);
    outside
        .ask
        .locks
        .insert("schema".into(), LockMode::Exclusive);
    let mut nested = ticket("nested", "p", Class::Suite, (0, 0), 0, STARVED);
    nested.parent = Some(owner.registration());
    nested
        .ask
        .locks
        .insert("schema".into(), LockMode::Exclusive);
    let p = plan_now(
        &m,
        &[live(owner.clone(), n)],
        vec![waiter(outside), waiter(nested.clone())],
        STARVED,
    );
    assert_eq!(granted(&p), vec![("nested".into(), 0)], "{p:?}");
    let mut actual = ticket("actual", "r", Class::Suite, (1, 1), 1, 0);
    actual
        .ask
        .locks
        .insert("schema".into(), LockMode::Exclusive);
    let p = plan_now(
        &m,
        &[live(owner, n - 1), live(actual, 1)],
        vec![waiter(nested)],
        STARVED,
    );
    assert!(matches!(reason(&p, "nested"), Reason::Lock { .. }), "{p:?}");
}

#[test]
fn a_nested_claim_waits_for_an_actual_holder_even_when_another_child_can_run() {
    let m = machine();
    let mut a = ticket("a", "p", Class::Suite, (1, 1), 1, 0);
    a.ask.locks.insert("y".into(), LockMode::Exclusive);
    let b = ticket("b", "q", Class::Suite, (1, 1), 1, 0);
    let mut holder = ticket("holder", "r", Class::Suite, (1, 1), 1, 0);
    holder.ask.locks.insert("lane".into(), LockMode::Shared);
    let mut earlier = ticket("earlier", "p", Class::Suite, (0, 0), 0, 1);
    earlier.parent = Some(a.registration());
    earlier.ask.locks.insert("lane".into(), LockMode::Exclusive);
    let mut later = ticket("later", "q", Class::Suite, (0, 0), 0, 2);
    later.parent = Some(b.registration());
    later.ask.locks.insert("lane".into(), LockMode::Shared);
    let waiting = [waiter(earlier), waiter(later)];
    let leases = [live(a, 1), live(b, 1), live(holder, 1)];
    let p = plan(&budget(&m), &m, &leases, &waiting, at(3));
    assert!(
        matches!(reason(&p, "earlier"), Reason::Lock { .. }),
        "{p:?}"
    );
    assert_eq!(granted(&p), vec![("later".into(), 0)], "{p:?}");
    let p = plan(&budget(&m), &m, &leases[..2], &waiting, at(4));
    assert_eq!(granted(&p), vec![("earlier".into(), 0)], "{p:?}");
}

#[test]
fn children_of_two_shared_holders_can_pass_an_outside_exclusive_waiter() {
    let m = machine();
    let mut first = ticket("first", "p", Class::Suite, (1, 1), 1, 0);
    let mut second = ticket("second", "q", Class::Suite, (1, 1), 1, 0);
    for parent in [&mut first, &mut second] {
        parent.ask.locks.insert("x".into(), LockMode::Shared);
    }
    let mut outside = ticket("outside", "r", Class::Suite, (1, 1), 1, 1);
    outside.ask.locks.insert("x".into(), LockMode::Exclusive);
    outside.ask.locks.insert("y".into(), LockMode::Exclusive);
    let mut left = ticket("left", "p", Class::Suite, (0, 0), 0, 2);
    let mut right = ticket("right", "q", Class::Suite, (0, 0), 0, 3);
    for (child, parent) in [(&mut left, &first), (&mut right, &second)] {
        child.parent = Some(parent.registration());
        child.ask.locks.insert("y".into(), LockMode::Shared);
    }
    let children = [waiter(left), waiter(right)];
    let mut leases = vec![live(first, 1), live(second, 1)];
    let mut waiting = vec![waiter(outside)];
    waiting.extend(children);
    let p = plan(&budget(&m), &m, &leases, &waiting, at(4));
    assert_eq!(
        granted(&p),
        vec![("left".into(), 0), ("right".into(), 0)],
        "{p:?}"
    );

    // An outside waiter that could otherwise take Y also cannot project a grant ahead
    // of children already in granted runs.
    waiting[0].ticket.ask.locks.remove("x");
    let p = plan(&budget(&m), &m, &leases, &waiting, at(4));
    assert_eq!(
        granted(&p),
        vec![("left".into(), 0), ("right".into(), 0)],
        "{p:?}"
    );

    // The same outside request, once granted, holds its lock against both children.
    leases.push(live(waiting.remove(0).ticket, 1));
    let p = plan(&budget(&m), &m, &leases, &waiting, at(4));
    for name in ["left", "right"] {
        assert!(matches!(reason(&p, name), Reason::Lock { .. }), "{p:?}");
    }
}

#[test]
fn a_registered_ticket_ages_on_the_boot_clock_and_an_unregistered_one_on_the_wall_clock() {
    let bound = 600;
    let mut registered = suite("registered", "p", 0);
    registered.registered_tick = Some(1_000);
    let young = Now {
        ms: u64::MAX,
        boot_ms: 1_599,
    };
    assert!(
        !starved(&registered, young, bound),
        "the wall clock is not read"
    );
    let old = Now {
        ms: 0,
        boot_ms: 1_600,
    };
    assert!(starved(&registered, old, bound));
    let asked = suite("asked", "p", 1_000);
    assert!(!starved(
        &asked,
        Now {
            ms: 1_599,
            boot_ms: u64::MAX
        },
        bound
    ));
    assert!(starved(
        &asked,
        Now {
            ms: 1_600,
            boot_ms: 0
        },
        bound
    ));
}
