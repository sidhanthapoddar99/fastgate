mod builds;
mod children;
mod cpu;
mod floor;
mod growth;
mod lending;
mod loan;
mod memory;
mod ordering;
mod priority;
mod sharing;
mod warm;

use super::*;
use crate::model::{Cap, Class, Kept, LockMode, PRESSURE_STOP, Slot};
use std::path::PathBuf;

const GIB: u64 = 1 << 30;

/// 32 threads, 128 GiB, all free: the default reserve leaves 24 threads.
fn machine() -> Machine {
    Machine::fixed(32, 128 * GIB, 128 * GIB)
}

fn budget(m: &Machine) -> Budget {
    let mut limits = crate::model::Limits::test_defaults();
    limits.reserve_memory = Some(fastgate_base::amount::Amount::Percent(20));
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
    let mut ticket = Ticket::fixture(run, threads.1, gib * GIB);
    ticket.who.project = project.into();
    ticket.who.class = class;
    ticket.ask.threads_min = threads.0;
    (ticket.seq, ticket.registered_tick) = (at, at);
    ticket.policy.kept = budget(&machine()).kept();
    ticket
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
        lease: Lease::fixture(t, threads),
        memory_now: Some(memory),
        held: 0,
        in_limits: 0,
        promised: None,
        cpu_threads: None,
        remaining_threads: None,
        age_ms: 60_000,
        grown_ms: None,
        narrowed_at_ms: None,
        slice: None,
    }
}

/// Waiters that have used up their patience, so each starts on what it is offered.
fn waiting(ts: Vec<Ticket>) -> Vec<Waiter> {
    ts.into_iter()
        .map(|ticket| Waiter {
            ticket,
            bounds: Vec::new(),
            patience: Patience::Since(60_000),
        })
        .collect()
}

/// Waiters whose own reserve is the one in `budget`.
fn keeping(budget: &Budget, mut ts: Vec<Ticket>) -> Vec<Waiter> {
    for ticket in &mut ts {
        ticket.policy.kept = budget.kept();
    }
    waiting(ts)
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
    let next = ticket("a", "p", Class::Suite, (1, 1), 8, 0);
    let p = run(&m, &[held], vec![next]);
    assert!(matches!(reason(&p, "a"), Reason::Memory { need, .. } if need == 8 * GIB));
}

#[test]
fn busy_cpus_outside_fastgate_past_the_reserve_shrink_the_threads() {
    let mut m = machine();
    m.busy_threads = 28.0;
    // 28 busy threads: 20 past the reserve of 8, so 4 of the 24 are left.
    let p = run(
        &m,
        &[],
        vec![
            suite("s", "p", 0),
            ticket("a", "p", Class::Edit, (1, 24), 1, 0),
        ],
    );
    assert_eq!(granted(&p), vec![("a".into(), 4)]);
    assert_eq!(
        reason(&p, "s"),
        Reason::Threads {
            need: 4,
            free: 0,
            outside: None
        }
    );
}

/// The end of a service asks for none, so that it gives back memory on a busy machine.
#[test]
fn what_needs_no_thread_starts_when_all_are_taken() {
    let mut m = machine();
    m.busy_threads = 32.0;
    let mut held = live(suite("x", "p", 0), 24);
    let mut end = ticket("a", "p", Class::Edit, (0, 1), 1, 0);
    end.cap.threads = Some(8);
    held.lease.ticket.cap = end.cap;
    let p = run(&m, &[held], vec![end, edit("e", "q", 0)]);
    assert_eq!(granted(&p), vec![("a".into(), 0)]);
    assert!(matches!(
        reason(&p, "e"),
        Reason::Threads {
            need: 1,
            free: 0,
            ..
        }
    ));
}

#[test]
fn saturated_outside_cpu_holds_both_edits_and_suites() {
    let mut m = machine();
    m.busy_threads = 32.0;
    let p = run(&m, &[], vec![suite("s", "p", 0), edit("e", "p", 0)]);
    assert!(granted(&p).is_empty());
    assert_eq!(
        reason(&p, "e"),
        Reason::Threads {
            need: 1,
            free: 0,
            outside: None
        }
    );
    assert_eq!(
        reason(&p, "s"),
        Reason::Threads {
            need: 4,
            free: 0,
            outside: None
        }
    );
}

/// `m` under so much memory pressure that nothing starts when it is short of memory.
fn pressed(mut m: Machine) -> Machine {
    m.memory_full10 = Some(PRESSURE_STOP);
    m
}

/// The kernel's number also counts a program at the limit of its own cgroup. Only a machine that has
/// less than a quarter of its memory left is short itself.
#[test]
fn memory_pressure_stops_new_starts_only_on_a_machine_that_is_short_of_memory() {
    let starts = |m: &Machine| run(m, &[], vec![edit("a", "p", 0)]);
    let short = Machine::fixed(32, 128 * GIB, 32 * GIB - 1);
    let p = starts(&pressed(short.clone()));
    let Reason::Pressure { full10, available } = reason(&p, "a") else {
        panic!("{:?}", reason(&p, "a"));
    };
    assert_eq!((full10, available), (PRESSURE_STOP, short.memory_available));
    assert_eq!(granted(&starts(&short)).len(), 1, "short and calm");
    let plenty = Machine::fixed(32, 128 * GIB, 32 * GIB);
    assert_eq!(granted(&starts(&pressed(plenty))).len(), 1);
}

#[test]
fn a_ram_build_gets_no_memory_under_pressure_on_a_short_machine() {
    let room = |m: &Machine| build_memory_room(&budget(m), m, &[]);
    let of = |available| Machine::fixed(32, 128 * GIB, available * GIB);
    assert!(room(&of(31)) > 5 * GIB, "what lies above the reserve");
    assert_eq!(room(&pressed(of(31))), 0);
    assert_eq!(room(&pressed(of(32))), room(&of(32)));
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

/// An 8-thread host with `busy` threads of measured load and a reserve of `reserve` threads.
fn eight(busy: f64, reserve: u64) -> (Machine, Budget) {
    let mut m = Machine::fixed(8, 32 * GIB, 32 * GIB);
    m.busy_threads = busy;
    let mut limits = crate::model::Limits::test_defaults();
    limits.reserve_cpu = fastgate_base::amount::Amount::Count(reserve);
    let b = limits.budget(&m).expect("budget");
    (m, b)
}

/// An idle 8-thread host with no reserve, as on the benchmark server.
fn idle_eight(busy: f64) -> (Machine, Budget) {
    eight(busy, 0)
}

#[test]
fn background_fraction_on_an_idle_host_admits_a_whole_machine_ask() {
    let (m, b) = idle_eight(0.3155);
    let whole = ticket("w", "p", Class::Suite, (8, 8), 1, 0);
    let p = plan(&b, &m, &[], &keeping(&b, vec![whole]), 1_000);
    assert_eq!(granted(&p), vec![("w".into(), 8)]);
}

#[test]
fn outside_load_past_half_a_thread_is_charged() {
    let (m, b) = idle_eight(0.6);
    let whole = ticket("w", "p", Class::Suite, (8, 8), 1, 0);
    let p = plan(&b, &m, &[], &keeping(&b, vec![whole]), 1_000);
    assert!(granted(&p).is_empty());
    assert_eq!(
        reason(&p, "w"),
        Reason::Threads {
            need: 8,
            free: 7,
            outside: None
        }
    );
}

#[test]
fn exactly_half_a_thread_outside_is_charged() {
    let (m, b) = idle_eight(0.5);
    let whole = ticket("w", "p", Class::Suite, (8, 8), 1, 0);
    let p = plan(&b, &m, &[], &keeping(&b, vec![whole]), 1_000);
    assert_eq!(
        reason(&p, "w"),
        Reason::Threads {
            need: 8,
            free: 7,
            outside: None
        }
    );
}

#[test]
fn a_leases_own_cpu_is_not_charged_as_outside_load() {
    // 2.3 busy threads, 2.0 of them the lease's own: 0.3 outside rounds to none.
    let (m, b) = idle_eight(2.3);
    let mut held = live(ticket("h", "p", Class::Suite, (2, 2), 1, 0), 2);
    held.cpu_threads = Some(2.0);
    let next = ticket("n", "p", Class::Suite, (6, 6), 1, 0);
    let p = plan(&b, &m, &[held.clone()], &keeping(&b, vec![next]), 1_000);
    assert_eq!(granted(&p), vec![("n".into(), 6)]);
    // 2.6 busy leaves 0.6 outside, charged as one thread.
    let (m, b) = idle_eight(2.6);
    let next = ticket("n", "p", Class::Suite, (6, 6), 1, 0);
    let p = plan(&b, &m, &[held], &keeping(&b, vec![next]), 1_000);
    assert_eq!(
        reason(&p, "n"),
        Reason::Threads {
            need: 6,
            free: 5,
            outside: None
        }
    );
}

#[test]
fn rounded_outside_load_is_charged_only_past_the_reserve() {
    // One reserved thread absorbs 1.4 rounded to 1.
    let (m, b) = eight(1.4, 1);
    let whole = ticket("w", "p", Class::Suite, (7, 7), 1, 0);
    let p = plan(&b, &m, &[], &keeping(&b, vec![whole]), 1_000);
    assert_eq!(granted(&p), vec![("w".into(), 7)]);
    // 1.6 rounds to 2, one past the reserve.
    let (m, b) = eight(1.6, 1);
    let whole = ticket("w", "p", Class::Suite, (7, 7), 1, 0);
    let p = plan(&b, &m, &[], &keeping(&b, vec![whole]), 1_000);
    assert_eq!(
        reason(&p, "w"),
        Reason::Threads {
            need: 7,
            free: 6,
            outside: None
        }
    );
}

#[test]
fn an_ask_wider_than_the_reserve_free_machine_never_fits() {
    let (m, b) = idle_eight(0.0);
    assert!(never_fits(&b, &m, &ticket("w", "p", Class::Suite, (8, 8), 1, 0)).is_none());
    let why = never_fits(&b, &m, &ticket("x", "p", Class::Suite, (9, 9), 1, 0));
    assert!(why.is_some_and(|w| w.contains("at least 9 threads")));
}

#[test]
fn an_ask_past_the_whole_budget_never_fits() {
    let m = machine();
    let b = budget(&m);
    assert!(never_fits(&b, &m, &suite("a", "p", 0)).is_none());
    let too_wide = ticket("a", "p", Class::Suite, (25, 25), 1, 0);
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
    let machine = machine();
    let mut holder = live(edit("holder", "other", 0), 1);
    holder.lease.kept = Some(Kept {
        threads: 16,
        memory: 96 * GIB,
        floor: 0,
    });
    let mut first = ticket("first", "p", Class::Edit, (1, 32), 1, 1);
    first.cap.threads_percent = Some(50);
    first.policy.kept = Kept {
        threads: 0,
        memory: 0,
        floor: 0,
    };
    let mut second = ticket("second", "q", Class::Edit, (1, 1), 20, 2);
    second.checkout_cap.memory_percent = Some(50);
    second.policy = first.policy;
    let plan = run(&machine, &[holder], vec![first, second]);
    assert_eq!(granted(&plan), [("first".to_owned(), 8)]);
    assert_eq!(
        reason(&plan, "second"),
        Reason::ShareMemory {
            checkout: true,
            need: 20 * GIB,
            free: 16 * GIB
        }
    );
}
