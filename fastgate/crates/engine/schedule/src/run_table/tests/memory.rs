//! A service run that can see its runner's real memory use.
use super::*;

fn full() -> (Table, Room) {
    let mut run = table(4 * CASE, 4);
    let first = granted(&mut run, "one", case(1)).unwrap();
    for _ in 1..4 {
        assert!(starts(&mut run, "one", case(1)));
    }
    assert!(!starts(&mut run, "two", case(2)));
    (run, first)
}

#[test]
fn real_use_waits_for_a_completion_then_funds_one_more_case_per_sample() {
    let (mut run, first) = full();
    assert_eq!(
        run.sample(CASE / 2, 100),
        None,
        "a late spike may still come"
    );
    assert!(starts(&mut run, "one", Ask::CaseEnded { room: first }));
    assert!(starts(&mut run, "two", case(2)));
    assert!(!starts(&mut run, "two", case(2)));
    assert_eq!(run.sample(CASE / 2, 200), Some(5));
    assert!(!starts(&mut run, "two", case(2)), "no CPU grant yet");
    assert!(starts(&mut run, "", Ask::Width { slots: Some(8) }));
    let extra = granted(&mut run, "two", case(2)).expect("a small measured wave");
    assert!(!starts(&mut run, "two", case(2)), "only one step");
    pressure_blocks_refills(run, extra);
}

fn pressure_blocks_refills(mut run: Table, extra: Room) {
    assert_eq!(
        run.sample(4 * CASE - MIB, 300),
        Some(8),
        "wake the queue for memory within the current eight slots"
    );
    assert_eq!(run.sampled_width(), None, "no more threads are funded");
    assert!(!starts(&mut run, "two", case(2)), "the grant is unchanged");
    assert!(starts(&mut run, "two", Ask::CaseEnded { room: extra }));
    assert!(starts(&mut run, "one", CASE_ENDED));
    assert!(
        !starts(&mut run, "two", case(2)),
        "pressure blocks even a refill"
    );
    run.sample(CASE / 2, 400);
    assert!(starts(&mut run, "two", case(2)), "room again");
    run.expire(401);
    assert!(!starts(&mut run, "two", case(2)), "no stale credit");
}

#[test]
fn real_use_keeps_the_full_charge_for_compilers() {
    let (mut run, first) = full();
    assert_eq!(run.sample(MIB, 50), None);
    assert!(starts(&mut run, "one", Ask::CaseEnded { room: first }));
    assert!(starts(&mut run, "two", case(2)));
    assert!(!starts(&mut run, "two", case(2)));
    assert_eq!(run.sample(CASE / 4, 100), Some(5));
    assert!(starts(&mut run, "", Ask::Width { slots: Some(5) }));
    assert!(!starts(&mut run, "build", build(3, 1)));
    assert!(
        !starts(&mut run, "two", case(2)),
        "waiting build has priority"
    );
}

#[test]
fn real_use_keeps_the_full_charge_beside_a_suite() {
    let mut mixed = table(4 * CASE, 5);
    assert!(starts(&mut mixed, "suite", suite(1, 2, 3 * CASE)));
    assert!(starts(&mut mixed, "cases", case(2)));
    assert!(starts(&mut mixed, "cases", CASE_ENDED));
    assert!(starts(&mut mixed, "cases", case(2)));
    assert!(!starts(&mut mixed, "cases", case(2)));
    assert_eq!(mixed.sample(MIB, 100), None);
    assert!(!starts(&mut mixed, "cases", case(2)));
}

#[test]
fn real_use_needs_a_fresh_reading_even_after_a_whole_case_has_finished() {
    let (mut run, first) = full();
    run.sample(MIB, 100);
    assert!(starts(&mut run, "one", Ask::CaseEnded { room: first }));
    assert!(starts(&mut run, "two", case(2)));
    assert!(!starts(&mut run, "two", case(2)));
    assert_eq!(run.sample(MIB, 200), Some(5));
    run.forget_sample();
    assert_eq!(run.sampled_width(), None);
    assert!(starts(&mut run, "", Ask::Width { slots: Some(5) }));
    assert!(!starts(&mut run, "two", case(2)));
}

#[test]
fn real_use_keeps_a_larger_grant_when_another_run_releases_memory() {
    let (mut run, first) = full();
    run.sample(MIB, 100);
    assert!(starts(&mut run, "one", Ask::CaseEnded { room: first }));
    assert!(starts(&mut run, "two", case(2)));
    assert!(!starts(&mut run, "two", case(2)));
    assert_eq!(run.sample(MIB, 200), Some(5));
    run = run.raised(gate(8 * CASE));
    assert!(starts(&mut run, "", Ask::Width { slots: Some(8) }));
    for _ in 4..8 {
        assert!(
            starts(&mut run, "two", case(2)),
            "the larger grant funds a whole case"
        );
    }
    assert!(!starts(&mut run, "two", case(2)));
}

#[test]
fn real_use_fills_only_whole_cases_at_once_then_takes_a_single_measured_step() {
    let mut run = table(5 * CASE + CASE / 2, 2);
    let first = granted(&mut run, "one", case(1)).unwrap();
    assert!(starts(&mut run, "one", case(1)));
    assert!(!starts(&mut run, "one", case(1)));
    assert_eq!(run.sample(MIB, 100), Some(5));
    assert!(starts(&mut run, "", Ask::Width { slots: Some(5) }));
    for _ in 2..5 {
        assert!(starts(&mut run, "one", case(1)));
    }
    assert!(!starts(&mut run, "one", case(1)));
    assert_eq!(run.sample(MIB, 200), None, "no case finished");
    assert!(starts(&mut run, "one", Ask::CaseEnded { room: first }));
    assert!(starts(&mut run, "one", case(1)));
    assert!(!starts(&mut run, "one", case(1)));
    assert_eq!(run.sample(MIB, 300), Some(6));
}

#[test]
fn a_gate_fills_its_existing_slots_and_returns_every_full_charge() {
    let mut run = table(6 * CASE, 12);
    let mut active: Vec<_> = (0..6)
        .map(|_| granted(&mut run, "one", case(1)).unwrap())
        .collect();
    assert!(!starts(&mut run, "one", case(1)));
    assert!(run.needs_sample());
    run.sample(MIB, 100);
    assert!(!starts(&mut run, "one", case(1)));
    assert!(starts(
        &mut run,
        "one",
        Ask::CaseEnded {
            room: active.pop().unwrap()
        }
    ));
    active.push(granted(&mut run, "one", case(1)).unwrap());
    for n in 7..=12 {
        assert_eq!(run.sample(MIB, 100), None, "already granted");
        active.push(granted(&mut run, "one", case(1)).unwrap());
        assert_eq!(run.in_use(), n);
        assert_eq!(run.held(true).bytes, CASE * u64::from(n));
        assert!(!starts(&mut run, "one", case(1)));
    }
    assert_eq!(run.measured_cases(), Some(12));
    for room in active {
        assert!(starts(&mut run, "one", Ask::CaseEnded { room }));
    }
    assert_eq!(run.in_use(), 0);
    assert_eq!(run.measured_cases(), None);
}

#[test]
fn a_proven_wave_needs_current_room_and_expires() {
    let mut run = table(4 * CASE, 8);
    run.observe(MIB, 100, Some((8, CASE)));
    for _ in 0..8 {
        assert!(starts(&mut run, "one", case(1)));
    }
    run.observe(4 * CASE, 200, Some((8, CASE)));
    assert!(starts(&mut run, "one", CASE_ENDED));
    assert!(!starts(&mut run, "one", case(1)), "late pressure");
    run.expire(201);
    assert!(!starts(&mut run, "one", case(1)), "old reading");
    run.observe(MIB, 300, Some((8, 3 * CASE)));
    assert!(
        !starts(&mut run, "one", case(1)),
        "prior peak without margin"
    );
    run.observe(MIB, 400, Some((8, CASE)));
    assert!(starts(&mut run, "one", case(1)));
}

#[test]
fn full_charges_that_fit_and_thread_shares_need_no_extra_measurement() {
    for allowance in [gate(8 * CASE), plain_run(4 * CASE, 8)] {
        let mut run = Table::new(allowance, 8);
        for _ in 0..8 {
            assert!(starts(&mut run, "a", case(1)));
        }
        assert!(!starts(&mut run, "a", case(1)));
        assert!(!run.needs_sample());
    }
}

#[test]
fn a_live_build_can_use_fully_paid_jobs_before_the_first_case() {
    let mut run = table(8 * JOB + CASE, 3);
    assert!(starts(&mut run, "build", soon(1, 12)));
    assert_eq!(run.jobs(), Some(3));
    assert_eq!(run.sample(JOB, 100), Some(8));
    assert_eq!(run.sample(8 * JOB + CASE, 200), None, "pressure");
    run.forget_sample();
    assert_eq!(run.sampled_width(), None);
}

#[test]
fn a_wave_with_no_spare_memory_asks_for_one_more_case_with_headroom() {
    let (mut run, first) = full();
    run.sample(CASE, 100);
    assert_eq!(
        run.demand().unwrap().bytes(5),
        6 * CASE,
        "the first four may still grow and need their margin"
    );
    assert!(starts(&mut run, "one", Ask::CaseEnded { room: first }));
    assert!(starts(&mut run, "two", case(2)));
    assert!(!starts(&mut run, "two", case(2)));
    run.sample(3 * CASE, 200);
    let next = run.demand().unwrap();
    assert_eq!(next.threads, 5);
    assert_eq!(next.bytes(5), 3 * CASE + 3 * CASE / 4 + CASE);
    assert_eq!(next.fits(next.bytes(5) - 1), 4);
    assert_eq!(next.fits(next.bytes(5)), 5);
    run.expire(201);
    assert_eq!(run.demand(), None, "expired readings grant nothing");
}

#[test]
fn a_wave_of_heavy_cases_asks_for_all_ready_work_even_below_the_slot_limit() {
    for (slots, loan) in [(8, 0), (28, 0), (28, CASE)] {
        let mut run = table(8 * CASE, slots);
        for _ in 0..8 {
            assert!(starts(&mut run, "busy", case(0)));
        }
        for i in 1..=20 {
            assert!(!starts(&mut run, &format!("waiting{i}"), case(i)));
        }
        granted(&mut run, "run", Ask::Lent { bytes: loan });
        run.sample(8 * CASE, 100);
        let demand = run.demand().unwrap();
        assert_eq!(demand.threads, 28, "{slots} slots, loan {loan}");
        assert_eq!(
            demand.bytes(28),
            30 * CASE,
            "one quarter on what is running"
        );
        assert_eq!(demand.fits(18 * CASE), 16);
    }
}

/// The first eight cases are still faulting in their 1.5 GiB each.
/// A ninth case must leave memory for the runner and late growth too.
#[test]
fn a_half_loaded_first_wave_leaves_room_for_the_runner() {
    let mut run = table(8 * CASE + 56 * MIB, 8);
    for _ in 0..8 {
        assert!(starts(&mut run, "a", case(1)));
    }
    assert!(!starts(&mut run, "a", case(1)));
    run.sample(5 * CASE, 100);
    let need = run.demand().unwrap();
    assert_eq!(need.bytes(9), 11 * CASE);
    assert!(need.fits(9 * CASE) < 9, "only the payloads would fit");
    run = run.raised(gate(9 * CASE));
    assert_eq!(run.sample(6 * CASE, 200), None, "not yet paid");
    run = run.raised(gate(11 * CASE));
    assert_eq!(run.sample(6 * CASE, 300), Some(9));
}
