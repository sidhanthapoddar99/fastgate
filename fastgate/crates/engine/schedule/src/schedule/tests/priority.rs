use super::*;

#[test]
fn the_edit_loop_goes_ahead_of_a_suite_that_asked_first() {
    let m = machine();
    let full = [live(suite("x", "q", 0), 20)];
    let p = run(&m, &full, vec![suite("a", "p", 0), edit("b", "p", 500)]);
    assert_eq!(names(&p), vec!["b", "a"]);
    assert_eq!(granted(&p), vec![("b".into(), 2)]);
    assert_eq!(
        reason(&p, "a"),
        Reason::Threads {
            need: 4,
            free: 2,
            outside: None
        }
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
fn edit_grants_do_not_keep_an_aged_suite_below_the_live_memory_floor() {
    let m = Machine::fixed(32, 128 * GIB, 19 * GIB);
    let mut b = budget(&m);
    b.reserve_memory = 8 * GIB;
    b.floor = 8 * GIB;
    let now = b.starve_after_ms;
    let batch = ticket("batch", "p", Class::Suite, (4, 4), 10, 0);
    let short = edit("short", "q", now);
    let occupied = live(edit("occupied", "q", 0), 1);
    let p = plan(&b, &m, &[occupied], &keeping(&b, vec![short, batch]), now);
    assert!(matches!(reason(&p, "batch"), Reason::Floor { .. }));
    assert_eq!(
        reason(&p, "short"),
        Reason::BehindStarved {
            run: RunId::new("batch").unwrap()
        }
    );
}

#[test]
fn a_short_suite_uses_returned_cpu_before_a_wider_waiter_can_start() {
    let mut holder = ticket("long", "q", Class::Suite, (1, 24), 8, 0);
    holder.expected_ms = Some(100_000);
    let mut running = live(holder, 24);
    running.remaining_threads = Some(22);
    let first = suite("wide", "p", 1);
    let mut short = ticket("short", "p", Class::Suite, (2, 2), 1, 2);
    short.expected_ms = Some(8_000);
    let p = run(&machine(), &[running], vec![first, short]);
    assert_eq!(names(&p), vec!["wide", "short"]);
    assert_eq!(
        reason(&p, "wide"),
        Reason::Threads {
            need: 4,
            free: 2,
            outside: None
        }
    );
    assert_eq!(granted(&p), vec![("short".into(), 2)]);
}
