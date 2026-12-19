//! A long suite does not start on fewer threads than its floor while waiting a moment, or for a
//! run that ends soon, gets it more.

use super::*;
use crate::model::{Limits, Pace};
use fastgate_base::amount::Amount;

/// Polly's suite on an 8-thread server: 103 s on 5.8 busy threads.
const POLLY: Pace = Pace {
    wall_ms: 103_171,
    millithreads: 5_780,
};
/// Its settle time: a twentieth of its best time.
const SETTLE_MS: u64 = 5_158;

/// An 8-thread server with no CPU reserve, and `busy` threads of work outside any lease.
pub(super) fn server(busy: f64) -> (Machine, Budget) {
    let mut m = Machine::fixed(8, 32 * GIB, 30 * GIB);
    m.busy_threads = busy;
    let limits = Limits {
        reserve_cpu: Amount::Count(0),
        ..Limits::test_defaults()
    };
    let budget = limits.budget(&m).expect("budget");
    (m, budget)
}

/// A suite of any width from one to eight threads, registered at `at`.
pub(super) fn lane(run: &str, at: u64, pace: Option<Pace>) -> Ticket {
    let mut t = Ticket::fixture(run, 8, 4 * GIB);
    t.ask.threads_min = 1;
    t.who.worktree = PathBuf::from(format!("/w/{run}"));
    t.pace = pace;
    t.expected_ms = pace.map(|pace| pace.wall_ms);
    (t.seq, t.registered_tick) = (at, at);
    t
}

pub(super) fn plan_at(busy: f64, leases: &[Live], ts: Vec<Ticket>, now: u64) -> Plan {
    let (m, b) = server(busy);
    plan(&b, &m, leases, &keeping(&b, ts), now)
}

/// A suite that holds 7 threads and ends in about 10 s.
fn ending_soon() -> Live {
    let mut holder = lane("holder", 0, None);
    holder.expected_ms = Some(70_000);
    live(holder, 7)
}

#[test]
fn a_long_suite_offered_one_thread_waits_for_its_floor() {
    // Polly's sample 02: four lanes registered at once, and the start-up of runs read as 7 busy
    // threads outside any lease. The first was let in on one thread and ran on it for 434 s.
    let four = (0..4).map(|at| lane(&format!("p{at}"), at, Some(POLLY)));
    let plan = plan_at(7.0, &[], four.collect(), 500);
    assert!(granted(&plan).is_empty(), "{plan:?}");
    assert_eq!(reason(&plan, "p0"), Reason::Threads { need: 2, free: 1 });
    // Once that load has passed, the first starts on more than the floor.
    let four = (0..4).map(|at| lane(&format!("p{at}"), at, Some(POLLY)));
    let plan = plan_at(0.0, &[], four.collect(), 1_500);
    assert!(
        granted(&plan).iter().all(|(_, width)| *width >= 2),
        "{plan:?}"
    );
    assert_eq!(granted(&plan).len(), 2, "{plan:?}");
}

#[test]
fn past_its_settle_time_it_starts_on_what_is_free() {
    let waits = plan_at(7.0, &[], vec![lane("p", 0, Some(POLLY))], SETTLE_MS - 1);
    assert_eq!(reason(&waits, "p"), Reason::Threads { need: 2, free: 1 });
    let starts = plan_at(7.0, &[], vec![lane("p", 0, Some(POLLY))], SETTLE_MS);
    assert_eq!(granted(&starts), [("p".to_owned(), 1)]);
}

#[test]
fn it_waits_past_its_settle_time_for_a_lease_that_gets_it_done_sooner() {
    let holder = [ending_soon()];
    let plan = plan_at(0.0, &holder, vec![lane("p", 0, Some(POLLY))], 60_000);
    assert!(
        matches!(reason(&plan, "p"), Reason::Threads { need, free: 1 } if need >= 2),
        "{plan:?}"
    );
    // When that lease has ended, it starts on every thread.
    let plan = plan_at(0.0, &[], vec![lane("p", 0, Some(POLLY))], 60_000);
    assert_eq!(granted(&plan), [("p".to_owned(), 8)]);
}

#[test]
fn a_run_alone_on_an_idle_machine_starts_at_once_on_every_thread() {
    for pace in [Some(POLLY), None] {
        let plan = plan_at(0.0, &[], vec![lane("p", 0, pace)], 0);
        assert_eq!(granted(&plan), [("p".to_owned(), 8)], "{pace:?}");
    }
    // A cap below the floor is all it could ever get, so it waits for nothing.
    let mut capped = lane("p", 0, Some(POLLY));
    capped.checkout_cap.threads = Some(1);
    let plan = plan_at(0.0, &[], vec![capped], 0);
    assert_eq!(granted(&plan), [("p".to_owned(), 1)]);
}

#[test]
fn the_floor_leaves_short_fixed_and_impatient_runs_alone() {
    let short = Pace::new(4_000, 20_000_000);
    let mut fixed = lane("fixed", 0, Some(POLLY));
    fixed.ask.threads_max = 1;
    let mut edit = lane("edit", 0, Some(POLLY));
    edit.who.class = Class::Edit;
    // Measured, but its pace was dropped because it must start before it could wait.
    let mut impatient = lane("impatient", 0, None);
    impatient.expected_ms = Some(POLLY.wall_ms);
    for t in [lane("short", 0, short), fixed, edit, impatient] {
        let run = t.run.to_string();
        let plan = plan_at(7.0, &[], vec![t], 10);
        assert_eq!(granted(&plan), [(run.clone(), 1)], "{run}");
    }
}

#[test]
fn a_suite_nothing_measured_counts_as_long() {
    let plan = plan_at(7.0, &[], vec![lane("new", 0, None)], 999);
    assert_eq!(reason(&plan, "new"), Reason::Threads { need: 2, free: 1 });
    let plan = plan_at(7.0, &[], vec![lane("new", 0, None)], 1_000);
    assert_eq!(granted(&plan), [("new".to_owned(), 1)]);
}

#[test]
fn a_run_past_the_wait_bound_skips_the_floor() {
    let holder = [ending_soon()];
    let plan = plan_at(0.0, &holder, vec![lane("p", 0, Some(POLLY))], 600_000);
    assert_eq!(granted(&plan), [("p".to_owned(), 1)]);
}

#[test]
fn a_run_that_will_not_wait_starts_on_what_it_is_offered() {
    let (m, b) = server(7.0);
    for pace in [None, Some(POLLY)] {
        let mut waiters = keeping(&b, vec![lane("now", 0, pace)]);
        waiters[0].waits = false;
        let plan = plan(&b, &m, &[], &waiters, 10);
        assert_eq!(granted(&plan), [("now".to_owned(), 1)], "{pace:?}");
    }
}

#[test]
fn a_short_grant_in_this_pass_can_save_a_long_suite_from_one_thread() {
    let m = machine();
    let mut short = ticket("short", "p", Class::Edit, (23, 23), 32, 1);
    short.expected_ms = Some(15_000);
    let mut long = ticket("long", "p", Class::Suite, (1, 32), 4, 2);
    long.pace = Some(Pace {
        wall_ms: 289_366,
        millithreads: 12_770,
    });
    long.expected_ms = Some(289_366);
    let peers = waiting(vec![short, long.clone()]);
    let first = plan(&budget(&m), &m, &[], &peers, 42_100);
    assert_eq!(granted(&first), [("short".into(), 23)]);
    assert!(matches!(
        reason(&first, "long"),
        Reason::Threads { free: 1, .. }
    ));
    let second = plan(&budget(&m), &m, &[], &waiting(vec![long]), 57_100);
    assert_eq!(granted(&second), [("long".into(), 24)]);
}
