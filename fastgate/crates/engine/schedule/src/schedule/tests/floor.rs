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
    let mut waiters = keeping(&b, ts);
    for w in &mut waiters {
        w.patience = Patience::Since(now.saturating_sub(w.ticket.registered_tick));
    }
    plan(&b, &m, leases, &waiters, now)
}

/// What the process of `t` plans with 1 thread of 8 free, `since` milliseconds after the queue first
/// offered it a thread.
fn after(since: u64, leases: &[Live], t: Ticket, now: u64) -> Plan {
    let (m, b) = server(7.0 - leases.len() as f64);
    let mut waiters = keeping(&b, vec![t]);
    waiters[0].patience = Patience::Since(since);
    plan(&b, &m, leases, &waiters, now)
}

/// It waits for 2 threads while 1 is free, for at most `within_ms` more.
fn narrow(within_ms: u64) -> Reason {
    Reason::Narrow {
        need: 2,
        free: 1,
        within_ms,
    }
}

/// A run that nobody measured a pace of, `age` milliseconds old, and idle on its one thread.
fn beside(age_ms: u64, expected_ms: Option<u64>) -> Live {
    let mut holder = lane("holder", 0, None);
    holder.expected_ms = expected_ms;
    Live {
        age_ms,
        cpu_threads: Some(0.0),
        ..live(holder, 1)
    }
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
    assert_eq!(reason(&plan, "p0"), narrow(SETTLE_MS - 500));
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
    let suite = || lane("p", 0, Some(POLLY));
    let waits = after(SETTLE_MS - 1, &[], suite(), 9_000);
    assert_eq!(reason(&waits, "p"), narrow(1));
    let starts = after(SETTLE_MS, &[], suite(), 9_000);
    assert_eq!(granted(&starts), [("p".to_owned(), 1)]);
}

/// On a full machine the wait for the first thread can take minutes. It uses up none of the wait
/// for a better width, or the suite would start on the first thread that comes free.
#[test]
fn a_long_wait_for_the_first_thread_leaves_the_wait_for_the_floor() {
    for (pace, settle) in [(Some(POLLY), SETTLE_MS), (None, 1_000)] {
        let plan = after(0, &[], lane("p", 0, pace), 120_000);
        assert_eq!(reason(&plan, "p"), narrow(settle));
    }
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
    // Beside programs that are no runs, nobody is known to give a thread back: the least.
    let plan = after(999, &[], lane("new", 0, None), 999);
    assert_eq!(reason(&plan, "new"), narrow(1));
    let plan = after(1_000, &[], lane("new", 0, None), 1_000);
    assert_eq!(granted(&plan), [("new".to_owned(), 1)]);
}

/// A run beside it that may end or settle down within ten seconds is worth those ten seconds. One
/// that is known to use its threads for longer is not.
#[test]
fn a_suite_nothing_measured_waits_longer_only_beside_a_run_that_may_free_threads() {
    let long = Some(100_000);
    for (holder, settle, why) in [
        (
            beside(30_000, None),
            10_000,
            "nothing says how long it takes",
        ),
        (beside(95_000, long), 10_000, "it ends in five seconds"),
        (beside(999, long), 10_000, "its whole grant still counts"),
        (beside(30_000, long), 1_000, "it goes on for longer"),
        (beside(300_000, long), 1_000, "it may never end"),
    ] {
        let plan = |since| {
            let holder = std::slice::from_ref(&holder);
            after(since, holder, lane("new", 0, None), 60_000)
        };
        assert_eq!(reason(&plan(settle - 1), "new"), narrow(1), "{why}");
        assert_eq!(granted(&plan(settle)), [("new".to_owned(), 1)], "{why}");
    }
}

/// The first plan with its floor free starts it, however long it could still wait.
#[test]
fn it_starts_as_soon_as_its_floor_is_free() {
    let (m, b) = server(5.0);
    let mut waiters = keeping(&b, vec![lane("new", 0, None)]);
    waiters[0].patience = Patience::Since(1);
    let plan = plan(&b, &m, &[beside(30_000, None)], &waiters, 40_000);
    assert_eq!(granted(&plan), [("new".to_owned(), 2)]);
}

/// What `own` plans while two suites wait below their floor, `now` milliseconds after both came.
fn as_planned_by(own: usize, second: Ticket, now: u64) -> Plan {
    let (m, b) = server(6.0);
    let mut waiters = keeping(&b, vec![lane("first", 0, None), second]);
    waiters[1 - own].patience = Patience::Its;
    waiters[own].patience = Patience::Since(10_000);
    plan(&b, &m, &[beside(30_000, None)], &waiters, now)
}

/// The older of two suites may start at its next look, so the younger one leaves it its thread,
/// and the older one is never held by the younger. Before the older one's wait can be over, either
/// may start.
#[test]
fn of_two_suites_that_wait_for_their_floor_the_older_starts_first() {
    let second = || lane("second", 1, None);
    let first = as_planned_by(0, second(), 60_000);
    assert_eq!(granted(&first), [("first".to_owned(), 1)], "{first:?}");
    let younger = as_planned_by(1, second(), 60_000);
    assert!(granted(&younger).is_empty(), "{younger:?}");
    assert_eq!(reason(&younger, "first"), narrow(10_000));
    let early = as_planned_by(1, second(), 9_999);
    assert_eq!(granted(&early), [("second".to_owned(), 1)], "{early:?}");
}

/// A younger run that takes any thread at once must not start between the end of the older one's
/// wait and its next look, or one after another could do so for as long as they come.
#[test]
fn a_younger_run_leaves_the_older_suite_the_thread_it_waited_with() {
    let mut fixed = lane("second", 1, None);
    fixed.ask.threads_max = 1;
    let plan = as_planned_by(1, fixed.clone(), 10_000);
    assert!(granted(&plan).is_empty(), "{plan:?}");
    // An agent's focused run goes ahead of every suite, so it never waits for one.
    fixed.who.class = Class::Edit;
    let plan = as_planned_by(1, fixed, 10_000);
    assert_eq!(granted(&plan), [("second".to_owned(), 1)], "{plan:?}");
}

/// The older suite keeps two threads free and the younger one none. Were only the thread kept, the
/// younger one would take another, and the older one would find none when it looks again.
#[test]
fn a_suite_that_may_start_first_brings_its_reserve_along() {
    let (m, b) = server(0.0);
    let holder = Live {
        cpu_threads: Some(5.0),
        ..live(lane("holder", 0, None), 5)
    };
    let mut older = lane("first", 0, None);
    let mut younger = lane("second", 1, None);
    younger.ask.threads_max = 1;
    (older.policy.kept, younger.policy.kept) = (b.kept(), b.kept());
    older.policy.kept.threads = 2;
    let waiter = |ticket, patience| Waiter {
        ticket,
        bounds: Vec::new(),
        patience,
    };
    let waiters = [
        waiter(older, Patience::Its),
        waiter(younger, Patience::Since(0)),
    ];
    let plan = plan(&b, &m, &[holder], &waiters, 10_000);
    assert!(granted(&plan).is_empty(), "{plan:?}");
}

/// The wait for a run that ends soon and the wait for the floor both count from the first offer.
#[test]
fn a_suite_that_waits_for_a_run_that_ends_soon_was_offered_a_width() {
    let holder = [ending_soon()];
    let suite = || lane("p", 0, Some(POLLY));
    let waits = plan_at(0.0, &holder, vec![suite()], 60_000);
    let why = reason(&waits, "p");
    assert!(matches!(why, Reason::Threads { .. }) && why.declines(&suite().ask));
    let full = plan_at(1.0, &holder, vec![suite()], 60_000);
    let why = reason(&full, "p");
    assert!(matches!(why, Reason::Threads { free: 0, .. }), "{why:?}");
    assert!(!why.declines(&suite().ask), "nothing was offered: {why:?}");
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
        waiters[0].patience = Patience::None;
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
