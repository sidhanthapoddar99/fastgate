//! Runs that say what their targets needed: one of 13 targets and one of 100, each ended or going
//! on, with a red target or with none, and a gate with its single checks.

use super::super::{HARBOR, SECOND, at, live};
use super::made::{Ran, gate, run};
use fastgate_base::progress::{State, Step, Target};
use fastgate_status::{
    CommandFailure, CommandRun, RunGraph, Running, ScriptCost, TargetNeeds, UnitCost, outcome,
};

/// A script: its name, when it started and how long it took, in seconds.
type Script = (&'static str, u64, u64);
/// A target: its name, the scripts it needs, when it started, the seconds it built and tested,
/// and its tests.
type Work = (&'static str, &'static [&'static str], u64, [u64; 2], u32);

const SCRIPTS: [Script; 2] = [("gen-types", 4, 3), ("ui-bundle", 7, 14)];
const RAN: [Work; 9] = [
    ("parser", &["gen-types"], 7, [16, 12], 480),
    ("api", &["gen-types"], 7, [16, 31], 1208),
    ("clients", &["gen-types"], 7, [9, 4], 66),
    ("browser", &["ui-bundle"], 21, [0, 39], 74),
    ("visual", &["ui-bundle"], 21, [0, 17], 31),
    ("contract", &["gen-types", "ui-bundle"], 21, [3, 8], 19),
    ("vector", &[], 4, [22, 9], 212),
    ("db-migrations", &[], 4, [0, 20], 49),
    ("docs", &[], 4, [0, 6], 12),
];
const REUSED: [(&str, Option<u64>); 4] = [
    ("queue", Some(33)),
    ("status", Some(9)),
    ("store", Some(16)),
    ("web", Some(58)),
];
/// What fails, and what does not run because of it.
const RED: &str = "ui-bundle";

fn needs(target: &str, needs: &[&str], first_red_ms: Option<u64>) -> TargetNeeds {
    TargetNeeds {
        kind: "test".into(),
        target: target.into(),
        needs: Some(needs.iter().map(|name| (*name).to_owned()).collect()),
        first_red_ms,
    }
}

fn script((name, start, took): Script, red: bool) -> ScriptCost {
    ScriptCost {
        kind: "test".into(),
        name: name.into(),
        status: if red {
            outcome::FAILED
        } else {
            outcome::PASSED
        }
        .into(),
        start_ms: Some(start * SECOND),
        wall_ms: took * SECOND,
        waited_ms: None,
    }
}

/// 13 targets: 9 that ran after two scripts, and 4 that a pass answered. `red`: a script fails,
/// and what needs it does not run.
pub(crate) fn thirteen(red: bool) -> CommandRun {
    let blocked = |work: &&Work| red && work.1.contains(&RED);
    let ran: Vec<Ran> = (RAN.iter())
        .map(|(name, _, start, took, tests)| {
            Ran("test", name, *start, *took, 12, 6.0, 3.0, [*tests, 0, 0])
        })
        .collect();
    let of = run(
        "1a2417a1f04-42f31",
        HARBOR,
        "slot-2",
        at(0, "14:29"),
        [0, 4, 16, 40, 2],
        &ran,
    );
    let all = RAN
        .iter()
        .map(|(name, scripts, ..)| needs(name, scripts, None));
    let reused = REUSED
        .iter()
        .map(|(name, _)| needs(name, &["gen-types"], None));
    let mut of = gate(of, &REUSED);
    of.command = "run".into();
    of.graph = Some(RunGraph {
        scripts: SCRIPTS.map(|one| script(one, red && one.0 == RED)).into(),
        targets: all.chain(reused).collect(),
        units: Vec::new(),
        folder_wait_ms: None,
    });
    for (name, ..) in RAN.iter().filter(blocked) {
        of.result = outcome::NOT_RUN.into();
        of.failures.push(never_began(name));
        if let Some(cost) = of.targets.iter_mut().find(|cost| cost.target == *name) {
            cost.status = outcome::NOT_RUN.into();
            (cost.start_ms, cost.end_ms, cost.wall_ms) = (None, None, 0);
            (cost.cases, cost.log) = (None, None);
        }
    }
    of
}

fn never_began(target: &str) -> CommandFailure {
    CommandFailure {
        target: target.into(),
        case_id: None,
        status: outcome::NOT_RUN.into(),
        why: None,
        location: None,
        cause: vec![format!(
            "target `{target}` did not run: step `{RED}` failed"
        )],
        same_cause: 0,
        same_cases: Vec::new(),
        rerun: None,
        log: None,
    }
}

/// 100 targets after one script and after none. `red`: one of them fails, and the last ones never
/// start.
pub(crate) fn hundred(red: bool) -> CommandRun {
    let names: Vec<String> = (0..100).map(|n| format!("crate-{n:02}")).collect();
    let mut of = run(
        "1a2417a2b18-42f77",
        HARBOR,
        "slot-2",
        at(0, "14:30"),
        [0, 2, 30, 60, 2],
        &[],
    );
    let first = super::made::cost(
        HARBOR,
        &of.id,
        &Ran("test", "crate", 5, [2, 3], 1, 1.5, 0.4, [40, 0, 0]),
    );
    let started = if red { 88 } else { 100 };
    of.targets = (names.iter().take(started).enumerate())
        .map(|(at, name)| {
            let (at, mut cost) = (at as u64, first.clone());
            let start = (5 + at / 4) * SECOND;
            let wall = (3 + at * 7 % 11) * SECOND;
            cost.target.clone_from(name);
            (cost.start_ms, cost.end_ms, cost.wall_ms) = (Some(start), Some(start + wall), wall);
            cost
        })
        .collect();
    let bad = 40;
    if red {
        of.targets[bad].status = outcome::FAILED.into();
        if let Some(cases) = &mut of.targets[bad].cases {
            (cases.passed, cases.failed) = (38, 2);
        }
        of.result = outcome::FAILED.into();
    }
    let red_ms = of.targets[bad].end_ms.filter(|_| red);
    let scripts = |at: usize| {
        if at.is_multiple_of(3) {
            &[][..]
        } else {
            &["gen-types"][..]
        }
    };
    let targets = names.iter().enumerate();
    let targets = targets.map(|(at, name)| needs(name, scripts(at), red_ms.filter(|_| at == bad)));
    of.graph = Some(RunGraph {
        scripts: vec![script(("gen-types", 2, 3), false)],
        targets: targets.collect(),
        units: Vec::new(),
        folder_wait_ms: None,
    });
    of
}

/// A gate: a script for its lint, one for its tests, and its single checks.
pub(crate) fn checked() -> CommandRun {
    let mut of = gate(
        run(
            "1a2417a3c22-42f90",
            HARBOR,
            "slot-2",
            at(0, "14:31"),
            [0, 3, 12, 28, 2],
            &[
                Ran("lint", "lint", 5, [0, 10], 1, 3.1, 0.9, [0; 3]),
                Ran("test", "api", 6, [12, 25], 60, 9.4, 11.6, [1208, 0, 4]),
            ],
        ),
        &[("web", Some(58))],
    );
    let unit = |kind: &str, name: &str, reused: bool, ms: u64| UnitCost {
        kind: kind.into(),
        name: name.into(),
        status: outcome::PASSED.into(),
        reused,
        wall_ms: Some(ms),
    };
    of.graph = Some(RunGraph {
        scripts: vec![
            ScriptCost {
                kind: "lint".into(),
                ..script(("fetch-rules", 3, 2), false)
            },
            script(("gen-types", 3, 3), false),
        ],
        targets: vec![
            needs("api", &["gen-types"], None),
            needs("web", &["gen-types"], None),
        ],
        units: vec![
            unit("lint", "clippy", false, 9_800),
            unit("lint", "oxlint", false, 1_200),
            unit("lint", "rustfmt", true, 700),
            unit("typecheck", "tsc web", true, 8_000),
        ],
        folder_wait_ms: Some(4_000),
    });
    of
}

/// The run of 13 while it goes on: its first script is done and the second is at work. `red`: a
/// target of it has failed already.
pub(crate) fn thirteen_now(red: bool) -> Running {
    let target = |(name, scripts, _, _, tests): &Work| {
        let waits = scripts.contains(&RED);
        let (state, ended) = match *name {
            "parser" if red => (State::Failed, Some(10_000)),
            "docs" => (State::Passed, Some(10_000)),
            "clients" => (State::Building, None),
            "db-migrations" => (State::Queued, None),
            _ if waits => (State::Queued, None),
            _ => (State::Running, None),
        };
        let started = (state != State::Queued).then_some(4_000);
        now(name, scripts, (state, started, ended), (*tests).into())
    };
    let passed = (State::Passed, None, None);
    let reused = REUSED.iter();
    let reused = reused.map(|(name, _)| now(name, &["gen-types"], passed, 40));
    let targets = RAN.iter().map(target).chain(reused).collect();
    let step = |name: &str, state, started_ms, ended_ms| Step {
        name: name.into(),
        state,
        started_ms: Some(started_ms),
        ended_ms,
    };
    let steps = vec![
        step("gen-types", State::Passed, 1_000, Some(4_000)),
        step(RED, State::Running, 4_000, None),
    ];
    going(targets, steps)
}

/// The run of 100 while it goes on. `red`: one has failed, and the rest will not start.
pub(crate) fn hundred_now(red: bool) -> Running {
    let target = |at: usize| {
        let state = match at {
            7 if red => (State::Failed, Some(4_000), Some(9_000)),
            0..30 => (State::Passed, Some(3_000), Some(8_000 + at as u64 * 100)),
            30..36 => (State::Running, Some(9_000), None),
            36..40 => (State::Building, Some(10_000), None),
            _ if red => (State::NotRun, None, None),
            _ => (State::Queued, None, None),
        };
        let scripts: &[&str] = if at.is_multiple_of(3) {
            &[]
        } else {
            &["gen-types"]
        };
        now(&format!("crate-{at:02}"), scripts, state, 40)
    };
    let step = Step {
        name: "gen-types".into(),
        state: State::Passed,
        started_ms: Some(1_000),
        ended_ms: Some(3_000),
    };
    going((0..100).map(target).collect(), vec![step])
}

/// Moments are from the start of the run, which began 20 seconds before the story's moment.
fn now(
    name: &str,
    needs: &[&str],
    (state, started, ended): (State, Option<u64>, Option<u64>),
    tests: u64,
) -> Target {
    let clock = |ms: u64| super::super::NOW as u64 - 20 * SECOND + ms;
    Target {
        name: name.into(),
        state,
        started_ms: started.map(clock),
        ended_ms: ended.map(clock),
        filter: None,
        usual_ms: Some(28_000),
        tests: Some(tests),
        waits: None,
        needs: needs.iter().map(|name| (*name).to_owned()).collect(),
        rung: None,
        late: Vec::new(),
    }
}

fn going(targets: Vec<Target>, steps: Vec<Step>) -> Running {
    let clock = |ms: u64| super::super::NOW as u64 - 20 * SECOND + ms;
    let steps = steps.into_iter().map(|step| Step {
        started_ms: step.started_ms.map(clock),
        ended_ms: step.ended_ms.map(clock),
        ..step
    });
    let label = format!("{} and {} others", targets[0].name, targets.len() - 1);
    Running {
        target: label,
        running_ms: 20 * SECOND,
        usual_ms: None,
        targets: Some(targets),
        steps: steps.collect(),
        ..live::queue().running.remove(0)
    }
}
