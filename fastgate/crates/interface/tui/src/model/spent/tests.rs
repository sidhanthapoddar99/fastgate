use super::*;
use fastgate_status::{CommandParts, Cpu, Held, Part, TargetPhases, Writes, outcome};

/// A target of kind `test` that took this long, the last `own` of it its own.
fn cost(wall: u64, own: u64, phases: [Option<u64>; 3]) -> TargetCost {
    let [build_ms, test_ms, lock_wait_ms] = phases;
    TargetCost {
        kind: "test".into(),
        target: "api".into(),
        status: outcome::PASSED.into(),
        start_ms: Some(1_000 + wall - own),
        end_ms: Some(1_000 + wall),
        wall_ms: wall,
        cases: None,
        writes: Part::Read(Writes {
            bytes: 0,
            source: "cgroup-io".into(),
        }),
        cpu: Part::Read(Cpu {
            cpu_ms: 2 * wall,
            waiting_ms: None,
        }),
        phases: Part::Read(TargetPhases {
            build_ms,
            test_ms,
            lock_wait_ms,
        }),
        placement: None,
        placement_reason: None,
        peak_bytes: None,
        average_bytes: None,
        log: None,
        why_ran: None,
        ram_bytes: Some(0),
        ram_skipped: None,
        held: Held::default(),
    }
}

fn unknown<T>() -> Part<T> {
    Part::Unknown {
        why: "it was stopped".into(),
    }
}

/// Wait, build, test and others.
fn parts(spent: Spent) -> [u64; 4] {
    let parts = Activity::ALL.map(|on| spent.on(on).expect("a part"));
    assert_eq!(parts.iter().sum::<u64>(), spent.whole, "{spent:?}");
    parts
}

#[test]
fn the_parts_of_a_target_add_up_to_its_time() {
    let of = |wall, own, phases| parts(Spent::target(&cost(wall, own, phases)));
    let zero = Some(0);
    assert_eq!(of(100, 100, [Some(60), Some(30), zero]), [0, 60, 30, 10]);
    // It got ready for 20 before its first own stage.
    assert_eq!(of(100, 80, [Some(50), Some(30), zero]), [0, 50, 30, 20]);
    // Without a build of its own, that time was a wait for the one it shares.
    assert_eq!(of(100, 80, [None, Some(75), zero]), [20, 0, 75, 5]);
}

#[test]
fn tests_that_ran_while_it_built_never_make_the_others_less_than_nothing() {
    let spent = Spent::target(&cost(100, 90, [Some(80), Some(40), Some(0)]));
    assert_eq!(parts(spent), [0, 60, 30, 10]);
    let more_than_all = cost(10, 10, [Some(u64::MAX), Some(u64::MAX), Some(0)]);
    assert_eq!(parts(Spent::target(&more_than_all)), [0, 5, 5, 0]);
}

#[test]
fn a_check_and_a_command_that_names_no_phase_count_as_testing() {
    let mut lint = cost(100, 90, [Some(70), None, None]);
    lint.kind = "lint".into();
    assert_eq!(parts(Spent::target(&lint)), [0, 0, 90, 10]);
    lint.phases = unknown();
    assert_eq!(parts(Spent::target(&lint)), [0, 0, 90, 10]);
    let plain = cost(100, 100, [None, None, None]);
    assert_eq!(parts(Spent::target(&plain)), [0, 0, 100, 0]);
}

#[test]
fn what_nobody_recorded_stays_unknown_and_its_time_is_still_told() {
    let mut cut = cost(100, 100, [None, None, None]);
    (cut.phases, cut.cpu) = (unknown(), unknown());
    let spent = Spent::target(&cut);
    assert_eq!(spent.whole, 100);
    assert!(Activity::ALL.iter().all(|on| spent.on(*on).is_none()));
    assert_eq!(busy(&cut), None);
    assert_eq!(busy(&cost(100, 100, [None, None, None])), Some(2.0));
}

/// A run of 100 with targets that ran side by side.
fn run(targets: Vec<TargetCost>) -> CommandRun {
    let mut doc = crate::testing::story();
    let Part::Read(commands) = &mut doc.commands else {
        panic!("the story has its commands");
    };
    let mut run = commands.runs.remove(0);
    run.whole_ms = 100;
    run.parts = Part::Read(CommandParts {
        waited_ms: 10,
        ready_ms: 5,
        built_ms: 40,
        tested_ms: 42,
        finished_ms: 3,
    });
    run.targets = targets;
    run
}

#[test]
fn the_run_stands_on_its_own_clock_and_adds_up_to_its_whole_time() {
    let both = [Some(40), Some(40), Some(0)];
    let run = run(vec![cost(80, 80, both), cost(80, 80, both)]);
    assert_eq!(parts(Spent::run(&run)), [10, 40, 42, 8]);
    // 320 of processor time over the 82 in which it built and tested: it held no threads before.
    assert_eq!(busy_run(&run), Ratio::Exact(320.0 / 82.0));
}

#[test]
fn a_run_with_a_target_nobody_measured_has_a_floor_and_one_that_never_started_costs_nothing() {
    let all = [Some(40), Some(40), Some(0)];
    let mut cut = cost(80, 80, all);
    cut.cpu = unknown();
    let mut never = cost(0, 0, [None, None, None]);
    (never.status, never.cpu) = (outcome::NOT_RUN.into(), unknown());
    let mut run = run(vec![cost(80, 80, all), never, cut]);
    assert_eq!(busy_run(&run), Ratio::AtLeast(1.9));
    run.targets.truncate(2);
    assert_eq!(busy_run(&run), Ratio::Exact(160.0 / 82.0));
    run.parts = unknown();
    assert_eq!(busy_run(&run), Ratio::Unknown);
    assert_eq!(Spent::run(&run).on(Activity::Wait), None);
}
