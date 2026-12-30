//! A look can fall between a burst of exits and the launches that replace them.

use super::*;

fn fill(table: &mut Table, width: u32) {
    let held = table.held(true).slots;
    assert!(held <= width);
    for _ in held..width {
        assert!(starts(table, "a", case(1)), "can refill to {width}");
    }
    assert!(!starts(table, "a", case(1)), "no more than {width}");
}

/// Two slots and three extra cases, each earned on a separate look. End all but `left`.
fn burst(left: u32) -> Table {
    let mut table = table(8 * CASE, 2);
    fill(&mut table, 2);
    for width in 3..=5 {
        granted(&mut table, "run", IDLE);
        fill(&mut table, width);
    }
    for _ in left..5 {
        granted(&mut table, "a", CASE_ENDED);
    }
    table
}

#[test]
fn a_look_above_the_slots_allows_the_whole_refill() {
    let mut table = burst(3);
    granted(&mut table, "run", IDLE);
    fill(&mut table, 5);
}

#[test]
fn a_look_below_the_slots_keeps_the_width_even_when_nobody_waits() {
    let mut table = burst(1);
    granted(&mut table, "a", Ask::NoCase { place: 1 });
    granted(&mut table, "run", IDLE);
    fill(&mut table, 5);
}

#[test]
fn expiry_blocks_extras_until_an_idle_look_renews_the_width() {
    let mut table = burst(2);
    table.expire(1);
    assert!(!starts(&mut table, "a", case(1)));
    let busy = Some(Busy {
        run: 0,
        machine: 0,
        usual: 2,
    });
    let until = Some(2);
    granted(&mut table, "run", Ask::Look { busy, until });
    table.expire(2);
    fill(&mut table, 5);
}

#[test]
fn repeated_looks_cannot_grow_a_width_that_was_never_filled() {
    let mut table = burst(5);
    for _ in 0..3 {
        granted(&mut table, "run", IDLE);
    }
    let mut drained = table.clone();
    granted(&mut drained, "a", CASE_ENDED);
    granted(&mut drained, "run", IDLE);
    fill(&mut drained, 5);
    fill(&mut table, 6);
}

#[test]
fn a_refill_still_needs_the_memory_for_each_extra_launch() {
    let mut table = table(2 * CASE, 2);
    granted(&mut table, "run", Ask::Lent { bytes: 2 * CASE });
    fill(&mut table, 2);
    for width in 3..=4 {
        granted(&mut table, "run", IDLE);
        fill(&mut table, width);
    }
    for _ in 0..2 {
        granted(&mut table, "a", CASE_ENDED);
    }
    granted(&mut table, "run", Ask::Lent { bytes: 0 });
    let loan = granted(&mut table, "run", IDLE).unwrap();
    assert_eq!(loan.bytes, CASE, "borrow for one case");
    fill(&mut table, 2);
    granted(&mut table, "run", Ask::Lent { bytes: CASE });
    fill(&mut table, 3);
}

#[test]
fn a_thread_cut_forgets_the_old_width() {
    let mut table = burst(1);
    granted(&mut table, "run", Ask::Width { slots: Some(1) });
    assert!(!starts(&mut table, "a", case(1)));
    granted(&mut table, "run", IDLE);
    fill(&mut table, 2);
}

#[test]
fn a_busy_missing_or_loan_only_look_forgets_the_old_width() {
    let cores = |run| Busy {
        run,
        machine: run,
        usual: 2,
    };
    let busy = (Some(cores(200)), Some(1));
    let missing = (None, Some(1));
    let loans = (Some(cores(0)), None);
    for (busy, until) in [busy, missing, loans] {
        let mut table = burst(2);
        granted(&mut table, "run", Ask::Look { busy, until });
        assert!(!starts(&mut table, "a", case(1)));
        granted(&mut table, "run", IDLE);
        fill(&mut table, 3);
    }
}
