mod children;
mod memory;
mod speculative;
mod turns;

use super::*;
use crate::model::{Ask, Cap, Grant, LockMode, Priority, Slot, Who};
use std::path::PathBuf;

const GIB: u64 = 1 << 30;

/// 32 threads, 128 GiB, all free: the default reserve leaves 24 threads, a lane of 4.
fn machine() -> Machine {
    Machine::fixed(32, 128 * GIB, 128 * GIB)
}

fn budget(m: &Machine) -> Budget {
    let mut limits = crate::model::Limits::from_config(&Default::default()).expect("defaults");
    limits.reserve_memory = Some(crate::model::Amount::Percent(20));
    limits.budget(m).expect("budget")
}

fn ticket(
    run: &str,
    project: &str,
    class: Class,
    threads: (u32, u32),
    gib: u64,
    at: u64,
) -> Ticket {
    Ticket {
        format: 1,
        run: RunId::new(run).expect("id"),
        who: Who {
            project: project.into(),
            worktree: PathBuf::from("/w"),
            target: "t".into(),
            class,
            priority: Priority::Normal,
            pid: 1,
            pid_start: 1,
            boot_id: None,
        },
        ask: Ask {
            threads_min: threads.0,
            threads_max: threads.1,
            memory: gib * GIB,
            temp: None,
            slots: Default::default(),
            locks: Default::default(),
            alone: false,
        },
        cap: Cap::default(),
        checkout_cap: Cap::default(),
        bounds: Vec::new(),
        disk: None,
        asked_at_ms: at,
        seq: 0,
        ledger_root: None,
        output_bindings: Default::default(),
        registered_tick: None,
        deadline_tick: None,
        policy: None,
        parent: None,
        needs: Vec::new(),
    }
}

fn suite(run: &str, project: &str, at: u64) -> Ticket {
    ticket(run, project, Class::Suite, (4, 8), 8, at)
}

fn edit(run: &str, project: &str, at: u64) -> Ticket {
    ticket(run, project, Class::Edit, (1, 2), 2, at)
}

fn live(t: Ticket, threads: u32) -> Live {
    let memory = t.ask.memory;
    Live {
        lease: Lease {
            ticket: t,
            grant: Grant {
                threads,
                memory,
                at_ms: 0,
                order: None,
            },
            kept: None,
        },
        memory_now: Some(memory),
        compiler_threads: 0,
        cpu_usec: None,
        cpu_threads: None,
        age_ms: 60_000,
        slice: None,
    }
}

fn waiting(ts: Vec<Ticket>) -> Vec<Waiter> {
    ts.into_iter()
        .map(|ticket| Waiter {
            ticket,
            held: None,
            bounds: Vec::new(),
            served_ms: 0,
        })
        .collect()
}

fn run(m: &Machine, leases: &[Live], ts: Vec<Ticket>) -> Plan {
    plan(&budget(m), m, leases, &waiting(ts), 1_000)
}

fn granted(p: &Plan) -> Vec<(String, u32)> {
    p.entries
        .iter()
        .filter_map(|(r, v)| match v {
            Verdict::Granted { threads, .. } => Some((r.to_string(), *threads)),
            Verdict::Waits { .. } => None,
        })
        .collect()
}

fn reason(p: &Plan, run: &str) -> Reason {
    match p.verdict(&RunId::new(run).expect("id")) {
        Some(Verdict::Waits { reason, .. }) => reason.clone(),
        other => panic!("{run} does not wait: {other:?}"),
    }
}

fn names(p: &Plan) -> Vec<String> {
    p.entries.iter().map(|(r, _)| r.to_string()).collect()
}

#[test]
fn an_empty_machine_grants_a_suite_its_most_threads() {
    let p = run(&machine(), &[], vec![suite("a", "p", 0)]);
    assert_eq!(granted(&p), vec![("a".into(), 8)]);
}

#[test]
fn the_edit_loop_goes_ahead_of_a_suite_that_asked_first() {
    let m = machine();
    let full = [live(suite("x", "q", 0), 20)];
    let p = run(&m, &full, vec![suite("a", "p", 0), edit("b", "p", 500)]);
    assert_eq!(names(&p), vec!["b", "a"]);
    assert_eq!(granted(&p), vec![("b".into(), 2)]);
    assert_eq!(reason(&p, "a"), Reason::Threads { need: 4, free: 0 });
}

#[test]
fn a_full_machine_still_starts_one_test_in_the_edit_lane() {
    let m = machine();
    let full = [
        live(suite("x", "q", 0), 8),
        live(suite("y", "q", 0), 8),
        live(suite("z", "r", 0), 4),
    ];
    let p = run(&m, &full, vec![suite("a", "p", 0), edit("b", "p", 900)]);
    assert_eq!(granted(&p), vec![("b".into(), 2)]);
    assert!(matches!(reason(&p, "a"), Reason::Threads { .. }));
}

#[test]
fn projects_take_turns() {
    let m = Machine::fixed(8, 128 * GIB, 128 * GIB);
    let ts = vec![
        suite("p1", "p", 0),
        suite("p2", "p", 1),
        suite("p3", "p", 2),
        suite("q1", "q", 3),
    ];
    let p = run(&m, &[], ts);
    assert_eq!(names(&p), vec!["p1", "q1", "p2", "p3"]);
}

#[test]
fn a_project_with_runs_going_waits_its_turn() {
    let m = machine();
    let busy = [live(suite("x", "p", 0), 4)];
    let p = run(&m, &busy, vec![suite("a", "p", 0), suite("b", "q", 5)]);
    assert_eq!(names(&p), vec!["b", "a"]);
}

#[test]
fn a_landing_gate_goes_first() {
    let mut land = suite("land", "p", 9);
    land.who.priority = Priority::Landing;
    let p = run(&machine(), &[], vec![edit("e", "q", 0), land]);
    assert_eq!(names(&p), vec!["land", "e"]);
}

#[test]
fn a_starved_suite_lets_only_the_edit_lane_pass() {
    let m = machine();
    let busy = [live(suite("x", "q", 0), 16)];
    let mut big = ticket("big", "p", Class::Suite, (8, 8), 8, 0);
    big.asked_at_ms = 0;
    let small = ticket("small", "r", Class::Suite, (2, 2), 1, 999);
    let p = plan(
        &budget(&m),
        &m,
        &busy,
        &waiting(vec![small, big, edit("e", "r", 999)]),
        600_001,
    );
    assert_eq!(names(&p)[0], "big");
    assert!(matches!(reason(&p, "big"), Reason::Threads { .. }));
    let run = RunId::new("big").expect("id");
    assert_eq!(reason(&p, "small"), Reason::BehindStarved { run });
    assert_eq!(granted(&p), vec![("e".into(), 2)]);
}

#[test]
fn nothing_starts_below_the_memory_floor() {
    let m = Machine::fixed(32, 128 * GIB, GIB);
    let p = run(&m, &[], vec![edit("a", "p", 0)]);
    assert!(matches!(reason(&p, "a"), Reason::Floor { .. }));
}

#[test]
fn work_outside_fastgate_past_the_reserve_shrinks_the_room() {
    // 100 GiB in use by other programs, 74 GiB past the reserve: 28 GiB are left.
    let m = Machine::fixed(32, 128 * GIB, 28 * GIB);
    let big = ticket("big", "p", Class::Suite, (1, 1), 27, 0);
    let p = run(&m, &[], vec![big, edit("e", "p", 0)]);
    assert!(matches!(reason(&p, "big"), Reason::Floor { .. }));
    assert_eq!(granted(&p), vec![("e".into(), 2)]);
}

#[test]
fn grants_not_yet_used_fill_fastgates_own_ledger() {
    // Enough is available that the reserve stays free; only the ledger stops the ask.
    let m = Machine::fixed(32, 128 * GIB, 128 * GIB);
    let mut held = live(suite("x", "q", 0), 4);
    held.lease.grant.memory = 96 * GIB;
    held.memory_now = Some(10 * GIB);
    let p = run(
        &m,
        &[held],
        vec![ticket("a", "p", Class::Suite, (1, 1), 4, 0)],
    );
    assert!(matches!(reason(&p, "a"), Reason::Memory { .. }));
}

#[test]
fn busy_cpus_outside_fastgate_past_the_reserve_shrink_the_threads() {
    let mut m = machine();
    m.busy_threads = 28.0;
    // 28 busy threads: 20 past the reserve of 8, so 4 of the 24 are left, all in the edit lane.
    let p = run(
        &m,
        &[],
        vec![
            suite("s", "p", 0),
            ticket("a", "p", Class::Edit, (1, 24), 1, 0),
        ],
    );
    assert_eq!(granted(&p), vec![("a".into(), 4)]);
    assert_eq!(reason(&p, "s"), Reason::Threads { need: 4, free: 0 });
}

#[test]
fn a_machine_swamped_by_other_work_still_starts_the_edit_loop() {
    let mut m = machine();
    m.busy_threads = 64.0;
    let p = run(
        &m,
        &[],
        vec![suite("s", "p", 0), edit("e", "p", 0), edit("f", "q", 0)],
    );
    assert_eq!(granted(&p), vec![("e".into(), 2), ("f".into(), 2)]);
    assert!(matches!(reason(&p, "s"), Reason::Threads { .. }));
    let p = run(
        &m,
        &[],
        vec![edit("e", "p", 0), edit("f", "q", 0), edit("g", "r", 0)],
    );
    assert_eq!(granted(&p).len(), 2, "the lane of 4 holds two runs of 2");
}

#[test]
fn memory_pressure_stops_new_starts() {
    let mut m = machine();
    m.memory_full10 = Some(PRESSURE_STOP);
    let p = run(&m, &[], vec![edit("a", "p", 0)]);
    assert!(matches!(reason(&p, "a"), Reason::Pressure { .. }));
}

#[test]
fn a_project_cap_bounds_its_runs() {
    let mut a = suite("a", "p", 0);
    a.cap = Cap {
        threads: Some(6),
        memory: None,
        ..Cap::default()
    };
    let busy = [live(suite("x", "p", 0), 4)];
    let p = run(&machine(), &busy, vec![a]);
    assert_eq!(reason(&p, "a"), Reason::ShareThreads { need: 4, free: 2 });
}

#[test]
fn slots_count_and_a_writer_is_not_passed_by_readers() {
    let pg = |count| Slot {
        count,
        capacity: 100,
        per_thread: false,
    };
    let mut reader = edit("r", "p", 0);
    reader.ask.locks.insert("tpl".into(), LockMode::Shared);
    reader.ask.slots.insert("pg".into(), pg(60));
    let busy = [live(reader, 1)];
    let mut writer = edit("w", "p", 1);
    writer.ask.locks.insert("tpl".into(), LockMode::Exclusive);
    let mut late = edit("late", "p", 2);
    late.ask.locks.insert("tpl".into(), LockMode::Shared);
    let mut slots = edit("s", "r", 3);
    slots.ask.slots.insert("pg".into(), pg(50));
    let p = run(&machine(), &busy, vec![writer, late, slots]);
    assert_eq!(reason(&p, "w"), Reason::Lock { name: "tpl".into() });
    let run_w = RunId::new("w").expect("id");
    assert_eq!(
        reason(&p, "late"),
        Reason::BehindLock {
            name: "tpl".into(),
            run: run_w
        }
    );
    assert_eq!(
        reason(&p, "s"),
        Reason::Slot {
            name: "pg".into(),
            need: 50,
            free: 40
        }
    );
}

#[test]
fn a_held_run_waits_without_a_place_and_blocks_nothing() {
    let mut ws = waiting(vec![suite("h", "p", 0), suite("a", "q", 5)]);
    ws[0].held = Some(HoldBy::Project);
    let m = machine();
    let p = plan(&budget(&m), &m, &[], &ws, 1_000);
    assert_eq!(names(&p), vec!["a", "h"]);
    assert_eq!(granted(&p), vec![("a".into(), 8)]);
    let held = p.verdict(&RunId::new("h").expect("id"));
    assert!(matches!(held, Some(Verdict::Waits { place: 0, .. })));
}

#[test]
fn an_ask_past_the_whole_budget_never_fits() {
    let m = machine();
    let b = budget(&m);
    assert!(never_fits(&b, &m, &suite("a", "p", 0)).is_none());
    let too_wide = ticket("a", "p", Class::Suite, (21, 21), 1, 0);
    assert!(never_fits(&b, &m, &too_wide).is_some());
    assert!(never_fits(&b, &m, &ticket("a", "p", Class::Edit, (21, 21), 1, 0)).is_none());
    assert!(never_fits(&b, &m, &ticket("a", "p", Class::Edit, (1, 1), 200, 0)).is_some());
    let mut slot = edit("s", "p", 0);
    slot.ask.slots.insert(
        "pg".into(),
        Slot {
            count: 5,
            capacity: 4,
            per_thread: false,
        },
    );
    assert!(never_fits(&b, &m, &slot).is_some());
}

#[test]
fn one_edit_run_takes_at_most_half_the_lane_while_another_waits() {
    let m = machine();
    let full = [
        live(suite("x", "q", 0), 8),
        live(suite("y", "q", 0), 8),
        live(suite("z", "r", 0), 4),
    ];
    let wide = |run: &str, at| ticket(run, "s", Class::Edit, (4, 4), 2, at);
    let alone = run(&m, &full, vec![wide("w", 0)]);
    assert_eq!(
        granted(&alone),
        vec![("w".into(), 4)],
        "alone, it may use the whole lane"
    );
    let one = ticket("o", "p", Class::Edit, (1, 1), 1, 500);
    let both = run(&m, &full, vec![wide("w", 0), one.clone()]);
    assert_eq!(reason(&both, "w"), Reason::Threads { need: 4, free: 2 });
    assert_eq!(granted(&both), vec![("o".into(), 1)]);
    let ranged = ticket("r", "s", Class::Edit, (1, 4), 2, 0);
    let shared = run(&m, &full, vec![ranged, one]);
    assert_eq!(granted(&shared), vec![("r".into(), 2), ("o".into(), 1)]);
}

#[test]
fn of_two_edit_runs_that_cannot_work_in_half_the_lane_one_starts() {
    let m = machine();
    let full = [
        live(suite("x", "q", 0), 8),
        live(suite("y", "q", 0), 8),
        live(suite("z", "r", 0), 4),
    ];
    let wide = |run: &str, at| ticket(run, "s", Class::Edit, (3, 3), 1, at);
    let p = run(&m, &full, vec![wide("a", 0), wide("b", 1)]);
    assert_eq!(granted(&p), vec![("a".into(), 3)], "{p:?}");
}

#[test]
fn a_lease_with_no_cpu_measure_hides_no_load_outside() {
    let mut m = machine();
    // The machine is 16 threads busy, 8 past the reserve; the lease's own use is not known yet.
    m.busy_threads = 16.0;
    let quiet = [live(suite("x", "q", 0), 8)];
    let t = ticket("t", "p", Class::Suite, (10, 10), 1, 0);
    let p = run(&m, &quiet, vec![t]);
    assert!(
        matches!(reason(&p, "t"), Reason::Threads { .. }),
        "the busy threads may all be outside load: {p:?}"
    );
}

#[test]
fn a_connection_pool_shrinks_a_thread_range_and_holds_back_the_next_run() {
    let pooled = |run: &str, threads, at| {
        let mut t = ticket(run, "p", Class::Suite, threads, 1, at);
        t.ask = t.ask.connections("pg-1:5432", 3, 10).expect("a pool");
        t
    };
    let p = run(
        &machine(),
        &[],
        vec![pooled("a", (1, 8), 0), pooled("b", (1, 2), 1)],
    );
    assert_eq!(
        granted(&p),
        vec![("a".into(), 3)],
        "3 threads take 9 of 10 connections"
    );
    let pool = crate::model::connection_pool("pg-1:5432");
    let waits = Reason::Slot {
        name: pool,
        need: 3,
        free: 1,
    };
    assert_eq!(reason(&p, "b"), waits);
    let bad = ticket("c", "p", Class::Suite, (1, 1), 1, 0)
        .ask
        .connections("a,b", 1, 10);
    assert!(bad.is_err(), "a comma would break FASTGATE_LEASE_SLOTS");
}

#[test]
fn a_checkout_caps_its_own_runs_and_every_checkout_obeys_the_project_ceiling() {
    let mut holder = suite("holder", "p", 0);
    holder.who.worktree = PathBuf::from("/checkout-a");
    holder.cap.threads = Some(8);
    holder.checkout_cap.threads = Some(4);
    let busy = [live(holder, 4)];

    let mut same = suite("same", "p", 1);
    same.who.worktree = PathBuf::from("/checkout-a");
    same.cap.threads = Some(12);
    let mut second = suite("second", "p", 2);
    second.who.worktree = PathBuf::from("/checkout-b");
    second.cap.threads = Some(12);
    let mut third = suite("third", "p", 3);
    third.who.worktree = PathBuf::from("/checkout-c");
    third.cap.threads = Some(12);

    let plan = run(&machine(), &busy, vec![same, second, third]);
    assert_eq!(
        reason(&plan, "same"),
        Reason::ShareThreads { need: 4, free: 0 }
    );
    assert_eq!(granted(&plan), [("second".to_owned(), 4)]);
    assert_eq!(
        reason(&plan, "third"),
        Reason::ShareThreads { need: 4, free: 0 }
    );
}

#[test]
fn percentages_use_the_effective_budget_after_a_live_reserve_tightens_it() {
    use crate::model::{Kept, WaitingPolicy};

    let machine = machine();
    let mut holder = live(edit("holder", "other", 0), 1);
    holder.lease.kept = Some(Kept {
        threads: 16,
        memory: 96 * GIB,
        floor: 0,
    });
    let mut first = ticket("first", "p", Class::Edit, (1, 32), 1, 1);
    first.cap.threads_percent = Some(50);
    first.policy = Some(WaitingPolicy {
        kept: Kept {
            threads: 0,
            memory: 0,
            floor: 0,
        },
        edit_lane: 0,
        starve_after_ms: 600_000,
    });
    let mut second = ticket("second", "q", Class::Edit, (1, 1), 20, 2);
    second.checkout_cap.memory_percent = Some(50);
    second.policy = first.policy;
    let plan = run(&machine, &[holder], vec![first, second]);
    assert_eq!(granted(&plan), [("first".to_owned(), 8)]);
    assert_eq!(
        reason(&plan, "second"),
        Reason::ShareMemory {
            need: 20 * GIB,
            free: 16 * GIB
        }
    );
}

mod outputs;
