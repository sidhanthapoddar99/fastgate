//! Suites that wait together share the free threads, and none starts on a few leftover ones when
//! waiting gets it done sooner.

use super::growth::{grants, growing};
use super::*;
use crate::model::Pace;

/// Keeps 12 threads busy for 20 s, so two of them fill the 24 threads of the test machine.
const HALF: Pace = Pace {
    wall_ms: 20_000,
    millithreads: 12_000,
};

fn paced(run: &str, threads: (u32, u32), at: u64) -> Ticket {
    let mut ticket = growing(run, threads, at);
    ticket.pace = Some(HALF);
    ticket
}

fn widths(plan: &Plan) -> Vec<u32> {
    granted(plan).into_iter().map(|(_, width)| width).collect()
}

/// A suite that holds `threads` and has run for `age` ms.
fn holding(threads: u32, age: u64) -> Live {
    let mut lease = live(paced("x", (1, 24), 0), threads);
    lease.age_ms = age;
    lease
}

#[test]
fn suites_that_wait_together_share_the_threads_evenly() {
    let three = ["a", "b", "c"].iter().zip(0..);
    let waiting = three.map(|(run, at)| paced(run, (1, 24), at)).collect();
    let plan = run(&machine(), &[], waiting);
    // Two on twelve and the third after them end all three at 40 s; all three on eight, at 30 s.
    assert_eq!(widths(&plan), [8, 8, 8]);
}

#[test]
fn as_many_suites_share_as_it_takes_to_keep_the_threads_busy() {
    let waiting = ["a", "b", "c", "d"].iter().zip(0..).map(|(run, at)| {
        let mut ticket = paced(run, (1, 24), at);
        ticket.pace = Pace::new(20_000, 120_000_000);
        ticket
    });
    let plan = run(&machine(), &[], waiting.collect());
    assert_eq!(widths(&plan), [6, 6, 6, 6]);
}

#[test]
fn a_run_alone_keeps_every_thread() {
    let plan = run(&machine(), &[], vec![paced("a", (1, 24), 0)]);
    assert_eq!(widths(&plan), [24]);
}

#[test]
fn a_suite_takes_no_more_than_its_ceiling_and_leaves_the_rest() {
    for (first, second) in [(4, 24), (24, 4)] {
        let waiting = vec![paced("a", (1, first), 0), paced("b", (1, second), 1)];
        let plan = run(&machine(), &[], waiting);
        assert_eq!(widths(&plan), [first.min(20), second.min(20)]);
    }
}

#[test]
fn a_suite_that_fills_its_width_shares_nothing() {
    let waiting = ["a", "b"].iter().zip(0..).map(|(run, at)| {
        let mut ticket = paced(run, (1, 24), at);
        ticket.pace = Pace::new(20_000, 440_000_000);
        ticket
    });
    let plan = run(&machine(), &[], waiting.collect());
    assert_eq!(widths(&plan), [24]);
}

#[test]
fn only_measured_suites_of_any_width_share() {
    let changes: [fn(&mut Ticket); 4] = [
        |ticket| ticket.pace = None,
        |ticket| ticket.who.class = Class::Edit,
        |ticket| ticket.ask.alone = true,
        |ticket| ticket.ask.threads_min = ticket.ask.threads_max,
    ];
    for (n, change) in changes.into_iter().enumerate() {
        // Ahead of a suite that would share, and behind one.
        let mut other = paced("other", (1, 24), 0);
        change(&mut other);
        let plan = run(&machine(), &[], vec![other.clone(), paced("a", (1, 24), 1)]);
        assert_eq!(granted(&plan), [("other".into(), 24)], "change {n}");
        (other.seq, other.registered_tick) = (2, 2);
        if other.who.class == Class::Suite {
            let plan = run(&machine(), &[], vec![paced("a", (1, 24), 1), other]);
            assert_eq!(granted(&plan), [("a".into(), 24)], "change {n}");
        }
    }
}

#[test]
fn suites_the_memory_cannot_hold_take_no_part() {
    let floor = budget(&machine()).floor;
    let pair = || vec![paced("a", (1, 24), 0), paced("b", (1, 24), 1)];
    // Room for one ask of 4 GiB.
    let m = Machine::fixed(32, 128 * GIB, floor + 6 * GIB);
    assert_eq!(widths(&run(&m, &[], pair())), [24]);
    // Room for both: the first leaves the second what it asks for.
    let m = Machine::fixed(32, 128 * GIB, floor + 9 * GIB);
    let plan = run(&m, &[], pair());
    assert_eq!(widths(&plan), [12, 12]);
    let memory: u64 = grants(&plan).iter().map(|(_, gib)| gib).sum();
    assert!((8..=9).contains(&memory), "{plan:?}");
}

#[test]
fn no_thread_is_handed_out_twice() {
    for held in 0..24 {
        for count in 1..6 {
            let leases: Vec<_> = (held > 0)
                .then(|| holding(held, 60_000))
                .into_iter()
                .collect();
            let names = (0..count).map(|n| (format!("r{n}"), n));
            let waiting = names.map(|(run, at)| paced(&run, (1, 24), at)).collect();
            let given: u32 = widths(&run(&machine(), &leases, waiting)).iter().sum();
            assert!(
                given > 0 && held + given <= 24,
                "{held} held, {given} given"
            );
        }
    }
}

#[test]
fn a_suite_waits_for_a_run_that_ends_soon_rather_than_start_on_one_thread() {
    let offered = |age, change: fn(&mut Ticket)| {
        let mut next = paced("a", (1, 24), 0);
        change(&mut next);
        run(&machine(), &[holding(23, age)], vec![next])
    };
    // One thread takes it 240 s. Twelve take it 20 s, and the other run needs at most 20 more.
    // At 30 s that run is late, and still likely to end.
    for age in [0, 10_000, 30_000] {
        let waits = reason(&offered(age, |_| ()), "a");
        let Reason::Threads { need, free, .. } = waits else {
            panic!("{waits:?}")
        };
        assert_eq!((need, free), (12, 1), "{age}");
    }
    let starts = |plan: Plan| assert_eq!(widths(&plan), [1]);
    // Nobody knows when a run at twice its time ends.
    starts(offered(40_000, |_| ()));
    starts(offered(0, |next| next.pace = None));
    starts(offered(0, |next| next.policy.starve_after_ms = 1_000));
    // It may not wait as long as the other run needs, so the wait would bring it nothing.
    starts(offered(0, |next| next.wider_ms = Some(20_000)));
    // A suite that one thread ends in 8 s starts at once.
    starts(offered(0, |next| next.pace = Pace::new(2_000, 8_000_000)));
}

/// Five minutes are the limit of the suite, so it waits for half of them at most. The other run
/// needs 20 s more each time, as when one short run follows another.
#[test]
fn a_wait_for_a_run_that_ends_soon_ends_in_time_to_start() {
    let budget = budget(&machine());
    let at = |ms| {
        let mut next = paced("a", (1, 24), 0);
        next.wider_ms = Some(150_000);
        plan(
            &budget,
            &machine(),
            &[holding(23, 0)],
            &keeping(&budget, vec![next]),
            ms,
        )
    };
    for ms in [0, 60_000, 129_999] {
        assert!(
            matches!(reason(&at(ms), "a"), Reason::Threads { free: 1, .. }),
            "{ms}"
        );
    }
    assert_eq!(widths(&at(130_000)), [1]);
}

/// Two runs of one suite on 8 cores, 2 of them the reserve. It takes 8.7 s on 6 threads and 48 s on
/// one. The first gave one thread back after 6.2 s, and has 2.5 s left.
#[test]
fn a_suite_that_is_short_only_on_many_threads_waits_for_them() {
    let (mut machine, budget) = eight(5.0, 2);
    machine.cpu_window_ms = Some(1_000);
    let suite = |run: &str| {
        let mut ticket = growing(run, (1, 8), 0);
        ticket.pace = Pace::new(8_700, 48_000_000);
        ticket
    };
    let mut first = live(suite("first"), 6);
    (first.age_ms, first.cpu_threads, first.remaining_threads) = (6_200, Some(5.0), Some(5));
    let next = |machine: &Machine, leases: &[Live]| {
        let waiting = keeping(&budget, vec![suite("next")]);
        plan(&budget, machine, leases, &waiting, 6_200)
    };
    let (need, free, outside) = (6, 1, None);
    let waits = reason(&next(&machine, &[first]), "next");
    assert_eq!(
        waits,
        Reason::Threads {
            need,
            free,
            outside
        }
    );
    machine.busy_threads = 0.0;
    assert_eq!(widths(&next(&machine, &[])), [6]);
}

#[test]
fn a_suite_does_not_wait_for_a_run_that_lasts_longer_than_it_would() {
    let mut long = holding(20, 0);
    (long.lease.ticket.pace, long.lease.ticket.expected_ms) = (None, Some(600_000));
    let plan = run(&machine(), &[long], vec![paced("a", (1, 24), 0)]);
    assert_eq!(widths(&plan), [4]);
}

/// Polly's suite as its four-worktrees cell measured it: 131 s on 3.66 busy threads, so two runs
/// leave threads idle on eight and three do not fit them evenly.
const POLLY_LANE: Pace = Pace {
    wall_ms: 131_384,
    millithreads: 3_659,
};

fn polly_lanes() -> Vec<Ticket> {
    (0..4)
        .map(|at| floor::lane(&format!("p{at}"), at, Some(POLLY_LANE)))
        .collect()
}

#[test]
fn suites_that_arrive_together_split_the_machine_evenly() {
    // Three and a fourth that waits for a whole run end the four later than two threads each.
    let plan = floor::plan_at(0.0, &[], polly_lanes(), 0);
    assert_eq!(widths(&plan), [2, 2, 2, 2], "{plan:?}");
}

#[test]
fn load_outside_at_the_first_plan_holds_back_the_last_suite_not_the_split() {
    for busy in [1.0, 2.0] {
        let plan = floor::plan_at(busy, &[], polly_lanes(), 0);
        assert_eq!(widths(&plan), [2, 2, 2], "{busy}: {plan:?}");
        assert!(
            matches!(reason(&plan, "p3"), Reason::Threads { .. }),
            "{plan:?}"
        );
    }
    // Once that load has passed, the last starts on its part beside the three.
    let three: Vec<_> = polly_lanes()
        .into_iter()
        .take(3)
        .map(|t| {
            let mut lease = live(t, 2);
            lease.age_ms = 500;
            lease
        })
        .collect();
    let last = polly_lanes().pop().expect("a fourth");
    let plan = floor::plan_at(0.0, &three, vec![last], 600);
    assert_eq!(widths(&plan), [2], "{plan:?}");
}

#[test]
fn suites_that_fill_an_even_part_go_in_turns_rather_than_all_at_once() {
    // At 5.8 busy threads, two at a time on four each end the four as soon as all four on two
    // each, and the first two end sooner.
    let pace = Pace::new(103_171, 596_328_000);
    let four = (0..4).map(|at| floor::lane(&format!("p{at}"), at, pace));
    let plan = floor::plan_at(0.0, &[], four.collect(), 0);
    assert_eq!(widths(&plan), [4, 4], "{plan:?}");
}

#[test]
fn warm_allowances_leave_only_the_incremental_peer_charge() {
    let m = Machine::fixed(32, 128 * GIB, budget(&machine()).floor + 20 * GIB);
    let mut first = paced("a", (1, 24), 0);
    let mut second = paced("b", (1, 24), 1);
    second.ask.memory = 12 * GIB;
    for t in [&mut first, &mut second] {
        t.ask.shared_memory.insert("x".into(), 3 * GIB);
    }
    let plan = run(&m, &[], vec![first, second]);
    assert_eq!(grants(&plan), [(12, 10), (12, 13)]);
}

#[test]
fn a_measured_edit_waits_only_for_a_profitable_nearby_release() {
    let m = machine();
    let mut next = paced("edit", (1, 24), 0);
    next.who.class = Class::Edit;
    next.pace = Pace::new(4_000, 48_000_000);
    let offered = |t: &Ticket, age, now| {
        let mut peer = holding(23, age);
        peer.lease.ticket.who.class = Class::Edit;
        plan(&budget(&m), &m, &[peer], &waiting(vec![t.clone()]), now)
    };
    // One thread would take 48 s. After 2 s the peer gives back 23 threads.
    assert!(matches!(
        reason(&offered(&next, 18_000, 0), "edit"),
        Reason::Threads { free: 1, .. }
    ));
    assert_eq!(widths(&offered(&next, 0, 0)), [1], "a long hold");
    assert_eq!(widths(&offered(&next, 18_000, 10_000)), [1], "wait used up");
    next.pace = Pace::new(9_000, 10_000_000);
    assert_eq!(widths(&offered(&next, 18_000, 0)), [1], "no gain");
    next.pace = None;
    assert_eq!(widths(&offered(&next, 18_000, 0)), [1], "no forecast");
}

mod parts;

fn with_service() -> Ticket {
    let mut t = paced("db-tests", (1, 24), 0);
    t.ask.service_bytes = 9 * GIB;
    t.ask.memory += t.ask.service_bytes;
    let g = t.ask.grow.as_mut().unwrap();
    g.base = t.ask.service_bytes;
    g.measured = GIB;
    t
}

fn ending(threads: u32, bytes: u64) -> Live {
    let mut t = ticket("ending", "q", Class::Suite, (threads, threads), 1, 0);
    t.ask.memory = bytes;
    t.expected_ms = Some(12_000);
    let mut active = live(t, threads);
    active.age_ms = 10_000;
    active
}

#[test]
fn a_suite_waits_for_memory_even_when_the_ending_run_has_no_busy_threads() {
    let mut m = machine();
    m.cpu_window_ms = Some(1_000);
    let mut idle = ending(1, 89 * GIB);
    idle.cpu_threads = Some(0.0);
    let plan = run(&m, &[idle], vec![with_service()]);
    assert!(matches!(
        reason(&plan, "db-tests"),
        Reason::Threads { free: 4, .. }
    ));
}

#[test]
fn a_suite_starts_when_released_threads_would_still_lack_runner_memory() {
    let mut long = ending(1, 89 * GIB - GIB / 2);
    long.lease.ticket.run = RunId::new("long").unwrap();
    long.lease.ticket.expected_ms = None;
    let plan = run(
        &machine(),
        &[long, ending(16, GIB / 2)],
        vec![with_service()],
    );
    assert_eq!(grants(&plan), [(4, 13)]);
}

#[test]
fn an_unrelated_finish_cannot_expand_a_capped_runner() {
    let m = machine();
    let mut project = with_service();
    project.cap.memory = Some(13 * GIB);
    let mut checkout = with_service();
    checkout.checkout_cap.memory = Some(13 * GIB);
    let mut peer = ending(1, 20 * GIB);
    peer.lease.ticket.who.project = checkout.who.project.clone();
    peer.lease.ticket.who.worktree = "another".into();
    // Credit a release below all three limits, then change just the checkout.
    let mut shared = with_service();
    shared.cap.memory = Some(33 * GIB);
    shared.checkout_cap.memory = Some(33 * GIB);
    let waiter = memory::under(shared, 33, 0);
    let mut same = peer.clone();
    same.lease.ticket.who.worktree = waiter.ticket.who.worktree.clone();
    same.lease.ticket.bounds = waiter.ticket.bounds.clone();
    let shared_plan = plan(&budget(&m), &m, &[same], &[waiter], 1_000);
    assert!(matches!(
        reason(&shared_plan, "db-tests"),
        Reason::Threads { free: 4, .. }
    ));
    let project_plan = run(&m, &[ending(1, 20 * GIB)], vec![project]);
    let local_plan = run(&m, &[peer], vec![checkout]);
    let group = memory::under(with_service(), 13, 0);
    let group_plan = plan(&budget(&m), &m, &[ending(1, 20 * GIB)], &[group], 1_000);
    assert_eq!(
        [project_plan, local_plan, group_plan].map(|p| grants(&p)),
        [vec![(4, 13)], vec![(4, 13)], vec![(4, 13)]],
    );
}

#[test]
fn an_earlier_offer_cannot_expand_another_projects_cap() {
    let mut first = ticket("first", "q", Class::Suite, (1, 1), 20, 0);
    first.expected_ms = Some(2_000);
    let mut next = with_service();
    next.seq = 1;
    next.registered_tick = 1;
    next.cap.memory = Some(13 * GIB);
    assert_eq!(
        grants(&run(&machine(), &[], vec![first, next])),
        [(1, 20), (4, 13)]
    );
}
