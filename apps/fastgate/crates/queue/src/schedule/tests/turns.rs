//! Who goes first across grants, and what a run that waits keeps from the runs after it: a
//! landing gate, a starved run's slots and locks, and conflicting lock claims by arrival.

use super::*;

const STARVED: u64 = 600_001;

fn waiter(t: Ticket, served_ms: u64) -> Waiter {
    Waiter {
        ticket: t,
        held: None,
        bounds: Vec::new(),
        served_ms,
    }
}

fn plan_now(m: &Machine, leases: &[Live], waiters: Vec<Waiter>, now: u64) -> Plan {
    plan(&budget(m), m, leases, &waiters, now)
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
        edit_lane: 0,
        starve_after_ms: 100,
    });
    let lax = ticket("lax", "q", Class::Suite, (1, 1), 3, 1_100);
    let p = plan_now(&m, &[], vec![waiter(strict, 0), waiter(lax, 0)], 1_100);
    assert!(matches!(reason(&p, "strict"), Reason::Floor { .. }));
    assert_eq!(granted(&p), vec![("lax".into(), 1)], "{p:?}");
}

#[test]
fn a_project_whose_run_just_ended_does_not_win_its_turn_again() {
    // 8 threads: the reserve leaves 6, the lane 1, so one suite of 4 fits at a time.
    let m = Machine::fixed(8, 128 * GIB, 128 * GIB);
    let a2 = ticket("a2", "a", Class::Suite, (4, 4), 1, 1);
    let b1 = ticket("b1", "b", Class::Suite, (4, 4), 1, 3);
    let p = plan_now(&m, &[], vec![waiter(a2, 900), waiter(b1, 0)], 1_000);
    assert_eq!(granted(&p), vec![("b1".into(), 4)], "a was served last");
}

#[test]
fn a_landing_gate_that_does_not_fit_holds_back_later_suites_at_once() {
    let m = machine();
    let busy = [live(suite("x", "q", 0), 18)];
    let mut land = ticket("land", "p", Class::Suite, (8, 8), 1, 5);
    land.who.priority = Priority::Landing;
    let small = ticket("small", "r", Class::Suite, (1, 1), 1, 0);
    let e = ticket("e", "r", Class::Edit, (1, 1), 1, 0);
    let ws = vec![waiter(land, 0), waiter(small, 0), waiter(e, 0)];
    let p = plan_now(&m, &busy, ws, 1_000);
    assert!(matches!(reason(&p, "land"), Reason::Threads { .. }));
    let run = RunId::new("land").expect("id");
    assert_eq!(reason(&p, "small"), Reason::BehindLanding { run });
    assert_eq!(
        granted(&p),
        vec![("e".into(), 1)],
        "the edit lane still passes"
    );
}

#[test]
fn an_edit_run_passing_a_starved_run_is_cut_to_the_lane() {
    let m = machine();
    let busy = [live(suite("x", "q", 0), 12)];
    let big = ticket("big", "p", Class::Suite, (16, 16), 1, 0);
    let wide = ticket("e", "r", Class::Edit, (1, 8), 1, STARVED - 1);
    let p = plan_now(&m, &busy, vec![waiter(big, 0), waiter(wide, 0)], STARVED);
    assert!(matches!(reason(&p, "big"), Reason::Threads { .. }));
    assert_eq!(granted(&p), vec![("e".into(), budget(&m).lane_threads)]);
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
    let ws = vec![waiter(big, 0), waiter(slot, 0), waiter(lock, 0)];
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
    let ws = vec![waiter(starved, 0), waiter(late, 0)];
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
    let p = plan_now(&m, &busy, vec![waiter(writer, 0), waiter(reader, 0)], 1_000);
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
        vec![waiter(slot, 0), waiter(small.clone(), 0)],
        STARVED,
    );
    assert!(
        matches!(reason(&p, "slot"), Reason::Threads { .. }),
        "{p:?}"
    );
    assert_eq!(granted(&p), vec![("small".into(), 1)], "{p:?}");
    // Wider than this admitter's whole budget, as a laxer admitter may have let it ask.
    let wide = ticket("wide", "p", Class::Suite, (26, 26), 1, 0);
    let p = plan_now(
        &m,
        &busy[1..],
        vec![waiter(wide, 0), waiter(small, 0)],
        STARVED,
    );
    assert!(
        matches!(reason(&p, "wide"), Reason::Threads { .. }),
        "{p:?}"
    );
    assert_eq!(granted(&p), vec![("small".into(), 1)], "{p:?}");
}

#[test]
fn a_lock_blocked_edit_cannot_reserve_half_the_lane() {
    let mut m = Machine::fixed(8, 64 * GIB, 64 * GIB);
    m.busy_threads = 8.0;
    let mut wide = ticket("wide", "p", Class::Edit, (2, 2), 1, 0);
    wide.seq = 1;
    wide.ask.locks.insert("schema".into(), LockMode::Exclusive);
    let mut narrow = ticket("narrow", "q", Class::Edit, (1, 1), 1, 0);
    narrow.seq = 2;
    narrow.ask.locks.insert("schema".into(), LockMode::Shared);
    let mut limits = budget(&m);
    limits.lane_threads = 2;
    let p = plan(&limits, &m, &[], &[waiter(wide, 0), waiter(narrow, 0)], 1);
    assert_eq!(granted(&p), vec![("wide".into(), 2)], "{p:?}");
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
        vec![waiter(outside, 0), waiter(nested, 0)],
        1,
    );
    assert_eq!(granted(&p), vec![("nested".into(), 0)], "{p:?}");
}

#[test]
fn a_peer_waiting_on_the_same_exclusive_slot_does_not_reserve_the_lane() {
    let mut m = Machine::fixed(8, 64 * GIB, 64 * GIB);
    m.busy_threads = 8.0;
    let exclusive = Slot {
        count: 1,
        capacity: 1,
        per_thread: false,
    };
    let mut wide = ticket("wide", "p", Class::Edit, (2, 2), 1, 0);
    wide.who.priority = Priority::Landing;
    wide.ask.slots.insert("db".into(), exclusive);
    let mut narrow = ticket("narrow", "q", Class::Edit, (1, 1), 1, 1);
    narrow.ask.slots.insert("db".into(), exclusive);
    let mut limits = budget(&m);
    limits.lane_threads = 2;
    let p = plan(&limits, &m, &[], &[waiter(wide, 0), waiter(narrow, 0)], 1);
    assert_eq!(granted(&p), vec![("wide".into(), 2)], "{p:?}");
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
        vec![waiter(outside, 0), waiter(nested, 0)],
        STARVED,
    );
    assert_eq!(granted(&p), vec![("nested".into(), 0)], "{p:?}");
}

#[test]
fn a_peers_shared_lock_cannot_leave_both_landing_and_edit_waiting() {
    let mut m = Machine::fixed(8, 64 * GIB, 64 * GIB);
    m.busy_threads = 8.0;
    let mut wide = ticket("wide", "p", Class::Edit, (2, 2), 1, 0);
    wide.who.priority = Priority::Landing;
    wide.ask.locks.insert("schema".into(), LockMode::Shared);
    let mut narrow = ticket("narrow", "q", Class::Edit, (1, 1), 1, 1);
    narrow.ask.locks.insert("schema".into(), LockMode::Shared);
    let mut limits = budget(&m);
    limits.lane_threads = 2;
    let p = plan(&limits, &m, &[], &[waiter(wide, 0), waiter(narrow, 0)], 1);
    assert_eq!(granted(&p), vec![("wide".into(), 2)], "{p:?}");
}

#[test]
fn a_peer_blocked_by_an_existing_landing_reservation_has_no_lane_share() {
    let mut m = Machine::fixed(8, 64 * GIB, 64 * GIB);
    m.busy_threads = 8.0;
    let mut landing = ticket("landing", "p", Class::Suite, (1, 1), 1, 0);
    landing.who.priority = Priority::Landing;
    landing.ask.locks.insert("schema".into(), LockMode::Shared);
    let wide = ticket("wide", "p", Class::Edit, (2, 2), 1, 1);
    let mut narrow = ticket("narrow", "q", Class::Edit, (1, 1), 1, 2);
    narrow.ask.locks.insert("schema".into(), LockMode::Shared);
    let mut limits = budget(&m);
    limits.lane_threads = 2;
    let waiters = [waiter(landing, 0), waiter(wide, 0), waiter(narrow, 0)];
    let p = plan(&limits, &m, &[], &waiters, 2);
    assert_eq!(granted(&p), vec![("wide".into(), 2)], "{p:?}");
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
    let mut outside = waiter(outside, 0);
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
        vec![outside, waiter(nested, 0)],
        STARVED,
    );
    assert_eq!(granted(&p), vec![("nested".into(), 0)], "{p:?}");
}

#[test]
fn a_waiting_outside_claim_cannot_take_the_lock_its_parent_needs() {
    let m = machine();
    let available = budget(&m);
    let n = available.threads - available.lane_threads;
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
        vec![waiter(outside, 0), waiter(nested.clone(), 0)],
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
        vec![waiter(nested, 0)],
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
    let waiting = [waiter(earlier, 0), waiter(later, 0)];
    let leases = [live(a, 1), live(b, 1), live(holder, 1)];
    let p = plan(&budget(&m), &m, &leases, &waiting, 3);
    assert!(
        matches!(reason(&p, "earlier"), Reason::Lock { .. }),
        "{p:?}"
    );
    assert_eq!(granted(&p), vec![("later".into(), 0)], "{p:?}");
    let p = plan(&budget(&m), &m, &leases[..2], &waiting, 4);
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
    let children = [waiter(left, 0), waiter(right, 0)];
    let mut leases = vec![live(first, 1), live(second, 1)];
    let mut waiting = vec![waiter(outside, 0)];
    waiting.extend(children);
    let p = plan(&budget(&m), &m, &leases, &waiting, 4);
    assert_eq!(
        granted(&p),
        vec![("left".into(), 0), ("right".into(), 0)],
        "{p:?}"
    );

    // An outside waiter that could otherwise take Y also cannot project a grant ahead
    // of children already in granted runs.
    waiting[0].ticket.ask.locks.remove("x");
    let p = plan(&budget(&m), &m, &leases, &waiting, 4);
    assert_eq!(
        granted(&p),
        vec![("left".into(), 0), ("right".into(), 0)],
        "{p:?}"
    );

    // The same outside request, once granted, holds its lock against both children.
    leases.push(live(waiting.remove(0).ticket, 1));
    let p = plan(&budget(&m), &m, &leases, &waiting, 4);
    for name in ["left", "right"] {
        assert!(matches!(reason(&p, name), Reason::Lock { .. }), "{p:?}");
    }
}

#[test]
fn a_peer_outside_the_reserved_lane_memory_does_not_split_its_threads() {
    let mut m = Machine::fixed(8, 64 * GIB, 64 * GIB);
    m.busy_threads = 8.0;
    let mut wide = ticket("wide", "p", Class::Edit, (2, 2), 1, 0);
    wide.who.priority = Priority::Landing;
    let narrow = ticket("narrow", "q", Class::Edit, (1, 1), 2, 1);
    let mut limits = budget(&m);
    limits.lane_threads = 2;
    limits.lane_memory = GIB;
    let p = plan(&limits, &m, &[], &[waiter(wide, 0), waiter(narrow, 0)], 1);
    assert_eq!(granted(&p), vec![("wide".into(), 2)], "{p:?}");
}
