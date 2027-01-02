//! The rules of every answer, over commands made by hand.

mod advice;
mod compare;
mod failures;
mod few_threads;
mod filters;
mod findings;
mod hours;
mod machine;
mod misses;
mod ram;
mod rebuilds;
mod refused;
mod reuse;
mod stories;
mod sums;
mod trends;
mod two;
mod update;
mod writes;

use crate::example::held;
use fastgate_analytics::commands::{Busy, Cases, Cause, Command, Failed, Parts, Phases};
use fastgate_analytics::commands::{Held, Reused, TargetCost, UnitCost, Waits, WhyRan};
use fastgate_analytics::outcome;
use fastgate_base::starter::Starter;
use std::time::Duration;

const SHOP: &str = "shop-4f2a9c01d7be";

fn secs(n: u64) -> Duration {
    Duration::from_secs(n)
}

/// A green run of `api` that began in this minute: 100 s, of which 10 s in line, with 4 threads.
fn run(id: &str, minute: i64) -> Command {
    Command {
        id: id.into(),
        short_id: Some(format!("short-{id}")),
        project: SHOP.into(),
        started_ms: minute * 60_000,
        saved_ms: None,
        uncommitted: None,
        command: "run".into(),
        args: Some(vec!["api".into()]),
        started_by: Starter::Agent {
            name: "Claude Code".into(),
            session: None,
        },
        worktree: "/code/shop/main".into(),
        commit: None,
        filter: None,
        fastgate: "0.7.0".into(),
        report: None,
        exit: 0,
        whole: secs(100),
        parts: Ok(Parts {
            waited: secs(10),
            ready: secs(5),
            built: secs(20),
            tested: secs(60),
            finished: secs(5),
        }),
        wait_reason: None,
        wait_kind: None,
        edited: None,
        grant_bytes: None,
        grant_threads: Some(4),
        widths: Some(held(&[(10, 4)])),
        targets: vec![target("api", 15, 95)],
        reused: Vec::new(),
        units: Vec::new(),
        failures: Vec::new(),
        graph: None,
    }
}

/// That run with 4 threads for 30 s, and with 12 for the 60 s that were left: 840 thread-seconds.
fn grown(id: &str, minute: i64) -> Command {
    Command {
        widths: Some(held(&[(10, 4), (40, 12)])),
        ..run(id, minute)
    }
}

/// A target that ran from one second to the other with two threads busy, the first 20 s building.
fn target(name: &str, start: u64, end: u64) -> TargetCost {
    let wall = secs(end - start);
    TargetCost {
        kind: "test".into(),
        target: name.into(),
        status: outcome::PASSED.into(),
        span: Some((secs(start), secs(end))),
        wall,
        cases: Some(Cases::default()),
        writes: Err("not measured".into()),
        cpu: Ok(Busy {
            cpu: wall * 2,
            waiting: None,
        }),
        phases: Ok(Phases {
            build: Some(secs(20)),
            test: Some(wall.saturating_sub(secs(20))),
            lock_wait: None,
        }),
        placement: None,
        peak_bytes: Some(1 << 20),
        waits: Waits {
            others: Some(Duration::ZERO),
        },
        held: Held::default(),
        why_ran: None,
        ram_bytes: None,
        ram_skipped: None,
        rebuilt: Vec::new(),
        rerun_cause: None,
        average_bytes: None,
        log: None,
    }
}

/// One unit of a gate's lint, which ran so many seconds.
fn unit(name: &str, seconds: Option<u64>, why: Option<&str>) -> UnitCost {
    UnitCost {
        step: "lint".into(),
        unit: name.into(),
        status: outcome::PASSED.into(),
        reused: false,
        time: seconds.map(secs),
        why_ran: why.map(WhyRan::new),
    }
}

/// The run as an older fastgate kept it, which did not say what its targets waited.
fn older(mut run: Command) -> Command {
    for target in &mut run.targets {
        target.waits = Waits::default();
    }
    run
}

/// The run with a target that took so many seconds longer, because it waited for others so long.
fn waited(mut run: Command, others: u64) -> Command {
    let target = &mut run.targets[0];
    target.wall += secs(others);
    target.waits = Waits {
        others: Some(secs(others)),
    };
    run
}

/// A target that never started, because an earlier one ended the run.
fn never_started(name: &str) -> TargetCost {
    TargetCost {
        status: outcome::NOT_RUN.into(),
        span: None,
        wall: Duration::ZERO,
        cpu: Err("it did not run".into()),
        phases: Err("it did not run".into()),
        peak_bytes: None,
        ..target(name, 0, 0)
    }
}

/// The run as it is when nobody measured where its time went, nor what its targets used.
fn unmeasured(mut run: Command) -> Command {
    run.parts = Err("the run was stopped".into());
    (run.grant_threads, run.widths) = (None, None);
    for target in &mut run.targets {
        target.cpu = Err("not measured".into());
        target.phases = Err("not measured".into());
        target.span = None;
    }
    run
}

/// The run with this one word for why each of its targets ran.
fn ran_for(mut run: Command, why: &str) -> Command {
    for target in &mut run.targets {
        target.why_ran = Some(WhyRan::new(why));
    }
    run
}

fn failed(mut run: Command, case: &str, line: &str) -> Command {
    run.exit = 1;
    run.failures.push(Failed {
        cause: Cause {
            target: "api".into(),
            location: Some("tests/api.rs:12:5".into()),
            lines: vec![line.into()],
        },
        case_id: case.into(),
        status: outcome::FAILED.into(),
        why: None,
        same_cause: 0,
        same_cases: Vec::new(),
        rerun: Some(format!("fastgate run api --case {case}")),
        log: None,
    });
    run
}

fn reused(target: &str, origin: &str) -> Reused {
    Reused {
        target: target.into(),
        origin: origin.into(),
        saved: Some(secs(80)),
        saved_bytes: None,
    }
}

/// A green run of `api` alone, whose tests took so long and kept so many threads busy.
fn timed(id: &str, minute: i64, time: u64, threads: u32) -> Command {
    let mut run = run(id, minute);
    run.targets = vec![target("api", 15, 15 + time)];
    run.targets[0].cpu = Ok(Busy {
        cpu: secs(time) * threads,
        waiting: None,
    });
    // 10 s in line and 10 s around the target.
    run.whole = secs(time + 20);
    run
}

/// One such run a minute, from this one on, for each time.
fn all_timed(from: i64, threads: u32, times: &[u64]) -> Vec<Command> {
    let run = |(at, time): (i64, &u64)| timed(&format!("{}", from + at), from + at, *time, threads);
    (0..).zip(times).map(run).collect()
}
