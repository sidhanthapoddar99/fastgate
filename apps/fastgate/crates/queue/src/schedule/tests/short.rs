use super::*;

#[test]
fn short_lane_qualification_requires_a_measurement_and_an_ask_that_fits() {
    let budget = budget(&machine());
    let mut ask = edit("short", "p", 0).ask;
    ask.threads_max = budget.lane_threads;
    ask.memory = budget.lane_memory;
    assert!(short_ask(&budget, &ask, Some(30_000)));
    assert!(!short_ask(&budget, &ask, Some(30_001)));
    assert!(!short_ask(&budget, &ask, None));

    ask.threads_max += 1;
    assert!(!short_ask(&budget, &ask, Some(1)));
    ask.threads_max -= 1;
    ask.memory += 1;
    assert!(!short_ask(&budget, &ask, Some(1)));
    ask.memory -= 1;
    ask.alone = true;
    assert!(!short_ask(&budget, &ask, Some(1)));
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
fn measured_edit_jobs_start_shortest_first_before_a_fresh_suite() {
    let mut slower = edit("slower", "p", 1);
    slower.expected_ms = Some(10_000);
    let mut faster = edit("faster", "p", 2);
    faster.expected_ms = Some(1_000);
    let batch = suite("batch", "p", 0);

    let p = run(&machine(), &[], vec![batch, slower, faster]);
    assert_eq!(names(&p), vec!["faster", "slower", "batch"]);
    assert_eq!(
        granted(&p),
        vec![
            ("faster".into(), 2),
            ("slower".into(), 2),
            ("batch".into(), 8)
        ]
    );
}

#[test]
fn an_aged_suite_gets_its_grant_before_a_new_measured_edit() {
    let machine = machine();
    let budget = budget(&machine);
    let now = budget.starve_after_ms;
    let mut short = edit("short", "p", now - 1);
    short.expected_ms = Some(1_000);
    let batch = suite("batch", "p", 0);

    let p = plan(&budget, &machine, &[], &waiting(vec![short, batch]), now);
    assert_eq!(names(&p), vec!["batch", "short"]);
    assert_eq!(granted(&p), vec![("batch".into(), 8), ("short".into(), 2)]);
}

#[test]
fn younger_edits_in_the_reserved_lane_leave_room_for_an_aged_suite() {
    let machine = machine();
    let budget = budget(&machine);
    let now = budget.starve_after_ms;
    let batch = ticket("batch", "p", Class::Suite, (16, 16), 1, 0);
    let busy = live(ticket("busy", "q", Class::Suite, (12, 12), 1, 0), 12);
    let mut short = edit("short", "r", now - 1);
    short.expected_ms = Some(1_000);
    let mut next = edit("next", "r", now);
    next.expected_ms = Some(500);

    let first = plan(
        &budget,
        &machine,
        &[busy],
        &waiting(vec![batch.clone(), short.clone()]),
        now,
    );
    assert!(matches!(reason(&first, "batch"), Reason::Threads { .. }));
    assert_eq!(granted(&first), vec![("short".into(), 2)]);

    let next = plan(
        &budget,
        &machine,
        &[live(short, 2)],
        &waiting(vec![next, batch]),
        now + 1,
    );
    assert_eq!(names(&next), vec!["batch", "next"]);
    assert_eq!(
        granted(&next),
        vec![("batch".into(), 16), ("next".into(), 2)]
    );
}

#[test]
fn a_younger_measured_edit_cannot_keep_an_aged_sole_run_waiting() {
    let machine = machine();
    let budget = budget(&machine);
    let now = budget.starve_after_ms;
    let mut sole = suite("sole", "p", 0);
    sole.ask.alone = true;
    let mut short = edit("short", "q", now);
    short.expected_ms = Some(1_000);
    let live_edit = live(edit("live-edit", "q", now - 1), 2);
    let waiting = waiting(vec![short, sole]);

    let p = plan(&budget, &machine, &[live_edit], &waiting, now);
    assert_eq!(reason(&p, "sole"), Reason::RunsAlone);
    assert_eq!(
        reason(&p, "short"),
        Reason::BehindStarved {
            run: RunId::new("sole").unwrap(),
        }
    );

    let p = plan(&budget, &machine, &[], &waiting, now + 1);
    assert_eq!(granted(&p), vec![("sole".into(), 8)]);
}

#[test]
fn a_fresh_landing_keeps_priority_over_a_measured_edit() {
    let mut landing = suite("landing", "p", 0);
    landing.who.priority = Priority::Landing;
    let mut short = edit("short", "q", 1);
    short.expected_ms = Some(1_000);

    let p = run(&machine(), &[], vec![short, landing]);
    assert_eq!(names(&p), vec!["landing", "short"]);
}

#[test]
fn an_aged_edit_can_take_all_of_the_free_edit_lane() {
    let m = machine();
    let b = budget(&m);
    let now = b.starve_after_ms;
    let wide = ticket(
        "wide",
        "p",
        Class::Edit,
        (b.lane_threads, b.lane_threads),
        2,
        0,
    );
    let short = edit("short", "q", now);
    let suite = live(suite("suite", "r", 0), b.threads - b.lane_threads);
    let p = plan(&b, &m, &[suite], &waiting(vec![short, wide]), now);
    assert_eq!(granted(&p), vec![("wide".into(), b.lane_threads)]);
}

#[test]
fn younger_edits_cannot_replenish_the_lane_while_an_aged_edit_needs_it_to_drain() {
    let m = machine();
    let b = budget(&m);
    let now = b.starve_after_ms;
    let wide = ticket("wide", "p", Class::Edit, (b.threads, b.threads), 2, 0);
    let short = edit("short", "q", now);
    let occupied = live(edit("occupied", "q", 0), 1);
    let p = plan(&b, &m, &[occupied], &waiting(vec![short, wide]), now);
    assert_eq!(
        reason(&p, "short"),
        Reason::BehindStarved {
            run: RunId::new("wide").unwrap()
        }
    );
}

#[test]
fn edit_grants_do_not_keep_an_aged_suite_below_the_live_memory_floor() {
    let m = Machine::fixed(32, 128 * GIB, 19 * GIB);
    let mut b = budget(&m);
    b.reserve_memory = 8 * GIB;
    b.floor = 8 * GIB;
    let now = b.starve_after_ms;
    let batch = ticket("batch", "p", Class::Suite, (4, 4), 10, 0);
    let short = edit("short", "q", now);
    let occupied = live(edit("occupied", "q", 0), 1);
    let p = plan(&b, &m, &[occupied], &waiting(vec![short, batch]), now);
    assert!(matches!(reason(&p, "batch"), Reason::Floor { .. }));
    assert_eq!(
        reason(&p, "short"),
        Reason::BehindStarved {
            run: RunId::new("batch").unwrap()
        }
    );
}
