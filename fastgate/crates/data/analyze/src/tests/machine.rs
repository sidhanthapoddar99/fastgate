use super::{grown, held, never_started, run, secs, target, unmeasured};
use crate::{MANY, Machine, machine};
use fastgate_analytics::commands::{Command, Parts};

const GIB: u64 = 1 << 30;

fn told(runs: &[Command]) -> Machine {
    machine(&runs.iter().collect::<Vec<_>>(), 10)
}

/// `run` whose wait in line took so long, for this reason.
fn waiting(id: &str, waited: u64, kind: Option<&str>) -> Command {
    let mut run = run(id, 0);
    run.parts = run.parts.map(|parts| Parts {
        waited: secs(waited),
        ..parts
    });
    run.wait_kind = kind.map(str::to_owned);
    run
}

#[test]
fn the_waits_of_one_reason_give_the_middle_one_and_the_longest() {
    let runs = [
        waiting("a", 1, Some("threads")),
        waiting("b", 2, Some("threads")),
        waiting("c", 60, Some("threads")),
        waiting("d", 5, None),
        waiting("e", 0, Some("threads")),
        unmeasured(run("f", 1)),
    ];
    let found = told(&runs);
    let [threads, untold] = &found.waits[..] else {
        panic!("{:?}", found.waits)
    };
    assert_eq!((threads.runs, threads.time.whole()), (3, Some(secs(63))));
    assert_eq!(
        (threads.each_ms.middle, threads.longest_ms),
        (Some(2_000.0), 60_000)
    );
    assert_eq!((untold.kind.as_deref(), untold.runs), (None, 1));
    let longest: Vec<&str> = found
        .longest
        .iter()
        .map(|w| w.run.run_id.as_str())
        .collect();
    assert_eq!(longest, ["c", "d", "b", "a"]);
}

#[test]
fn a_run_is_at_work_from_its_first_target_to_its_last() {
    // At work from second 15 to 95, 75 to 155 and 255 to 335.
    let (first, mut second, mut third) = (run("a", 0), run("b", 1), run("c", 4));
    second.widths = Some(held(&[(10, 8)]));
    // The gap between two targets of one run is no pause of the run.
    third.targets = vec![target("api", 15, 35), target("web", 60, 95)];
    third.targets.push(never_started("mail"));
    let mut blind = run("d", 1);
    blind.targets[0].span = None;
    let mut nothing = run("e", 1);
    nothing.targets.clear();
    let found = told(&[first, second, third, blind, nothing]).beside;
    let rows: Vec<_> = found
        .at_once
        .iter()
        .map(|at| (at.runs, at.ms, at.threads))
        .collect();
    // 60 s of the first alone, 20 s both, 60 s the second alone, then 80 s of the third.
    let alone = (60.0 * 4.0 + 60.0 * 8.0 + 80.0 * 4.0) / 200.0;
    let want = [
        (0, 100_000, Some(0.0)),
        (1, 200_000, Some(alone)),
        (2, 20_000, Some(12.0)),
    ];
    assert_eq!(rows, want);
    assert_eq!((found.runs, found.unknown), (3, 1));
    let shares: f64 = found.at_once.iter().filter_map(|at| at.share).sum();
    assert!((shares - 1.0).abs() < 1e-9, "{shares}");
}

/// At work from second 15 to 95: 25 s with 4 threads and 55 s with 12.
#[test]
fn the_threads_of_the_runs_at_work_are_those_of_each_moment() {
    let mut untold = run("b", 9);
    untold.widths = None;
    let found = told(&[grown("a", 0), untold]).beside;
    let [row] = &found.at_once[..] else {
        panic!("{:?}", found.at_once)
    };
    let threads = (25.0 * 4.0 + 55.0 * 12.0) / 80.0;
    assert_eq!((row.runs, row.ms, row.threads), (1, 80_000, Some(threads)));
    assert_eq!((found.runs, found.unknown), (1, 1));
}

#[test]
fn the_last_row_holds_the_time_of_more_runs_too() {
    let runs: Vec<Command> = (0..8).map(|n| run(&n.to_string(), 0)).collect();
    let found = told(&runs).beside;
    let [row] = &found.at_once[..] else {
        panic!("{:?}", found.at_once)
    };
    assert_eq!((row.runs, row.ms, row.threads), (MANY, 80_000, Some(32.0)));
    assert_eq!(told(&[]).beside.at_once, []);
}

#[test]
fn memory_is_told_for_the_runs_of_the_same_targets_that_know_it() {
    let granted = |id: &str, gib: u64, held: &[u64]| {
        let mut run = run(id, 0);
        run.grant_bytes = Some(gib * GIB);
        let names = ["web", "api"];
        run.targets = (held.iter().zip(names))
            .map(|(held, name)| {
                let mut target = target(name, 15, 95);
                target.peak_bytes = Some(held * GIB);
                target
            })
            .collect();
        run
    };
    let mut never = granted("c", 8, &[2]);
    never.targets.push(never_started("api"));
    let mut untold = granted("d", 8, &[2, 1]);
    untold.targets[1].peak_bytes = None;
    let runs = [
        granted("a", 32, &[2, 1]),
        granted("b", 8, &[2]),
        never,
        untold,
        run("e", 0),
    ];
    let found = told(&runs).memory;
    let rows: Vec<_> = (found.rows.iter())
        .map(|row| (row.targets.join(" "), row.runs, row.held_bytes.middle))
        .collect();
    let gib = |n: u32| Some(f64::from(n) * 1_073_741_824.0);
    assert_eq!(
        rows,
        [("api web".into(), 1, gib(3)), ("web".into(), 2, gib(2))]
    );
    assert_eq!((found.runs, found.unknown, found.in_all), (3, 2, 2));
    assert_eq!(found.rows[1].held_share.middle, Some(0.25));
    let share = found.rows[0].share.expect("some memory");
    assert!((share - 32.0 / 48.0).abs() < 1e-9, "{share}");
}
