//! The eighteen causes of two weeks: two that fail now, one that could not run, two that only
//! sometimes fail, and thirteen that pass again.

mod older;

use super::runs::{FRIDAY, TODAY, log_of};
use super::{CSWAP, FASTGATE, HARBOR, at, tree};
use fastgate_status::{CausePlace, CauseState, CommandFailure, FailureCause};
use older::{older, passed};

/// One cause: project, target, place, its lines, its state, first and last met, in how many
/// commands and tests, and the checkouts.
struct Met {
    project: &'static str,
    target: &'static str,
    location: Option<&'static str>,
    cause: &'static [&'static str],
    now: CauseState,
    first: i64,
    last: i64,
    commands: u32,
    tests: &'static [&'static str],
    count: u32,
    slots: &'static [&'static str],
    run: &'static str,
}

/// A failure as a run keeps it, from the cause it stands for.
pub(super) fn failure(name: &str) -> CommandFailure {
    let (cause, status) = match name {
        "create" => (&NOW[0], "failed"),
        "sidebar" => (&NOW[1], "failed"),
        "uv" => (&NOW[2], "not_run"),
        "rename" => (&NOW[3], "failed"),
        "grant" => (&NOW[4], "failed"),
        _ => panic!("no failure {name} in the story"),
    };
    let met = cause();
    let whole = full(&met);
    CommandFailure {
        target: whole.target,
        case_id: whole.cases.first().cloned(),
        status: status.into(),
        why: None,
        location: whole.location,
        cause: whole.cause,
        same_cause: whole.case_count.saturating_sub(1),
        same_cases: whole.cases.iter().skip(1).cloned().collect(),
        rerun: whole.rerun,
        log: whole.log,
    }
}

/// The causes that a listed run met.
const NOW: [fn() -> Met; 5] = [create, sidebar, uv, rename, grant];

fn create() -> Met {
    Met {
        project: HARBOR,
        target: "api",
        location: Some("crates/api/tests/projects.rs:118:9"),
        cause: &[
            "assertion `left == right` failed: create returns 201",
            "  left: 409",
            " right: 201",
        ],
        now: CauseState::Failing,
        first: at(0, "13:12"),
        last: at(0, "14:02"),
        commands: 4,
        tests: &[
            "projects::create_returns_201",
            "projects::create_twice",
            "projects::rename_keeps_id",
        ],
        count: 3,
        slots: &["slot-2"],
        run: TODAY,
    }
}

fn sidebar() -> Met {
    Met {
        target: "web",
        location: Some("tests/sidebar.spec.ts:31:5"),
        cause: &["timed out after 30s waiting for .sidebar"],
        first: at(0, "14:24"),
        last: at(0, "14:24"),
        commands: 1,
        tests: &["sidebar: keeps its width"],
        count: 1,
        slots: &["slot-3"],
        run: "1a24177b0c5-42d1e",
        ..create()
    }
}

fn uv() -> Met {
    Met {
        project: CSWAP,
        target: "gate",
        location: None,
        cause: &["uv was not found on PATH"],
        now: CauseState::NotRun,
        first: at(0, "13:48"),
        last: at(0, "13:48"),
        commands: 1,
        tests: &[],
        count: 0,
        slots: &["main"],
        run: "1a24163a2d9-40b64",
    }
}

fn rename() -> Met {
    Met {
        location: Some("crates/api/tests/projects.rs:161:9"),
        cause: &[
            "assertion `left == right` failed: rename returns 200",
            "  left: 404",
            " right: 200",
        ],
        tests: &[
            "projects::rename_returns_200",
            "projects::rename_twice",
            "projects::rename_keeps_id",
        ],
        slots: &["slot-3"],
        run: FRIDAY,
        ..passed(HARBOR, "api", &[], [1, 1], "16:48", 1)
    }
}

fn grant() -> Met {
    Met {
        location: Some("crates/engine/schedule/src/plan.rs:88:9"),
        tests: &[],
        count: 0,
        slots: &["slot-1"],
        run: "1a23c2b96f1-3ac55",
        ..passed(
            FASTGATE,
            "lint",
            &["unused variable: `grant`"],
            [1, 1],
            "15:21",
            3,
        )
    }
}

pub(super) fn all() -> Vec<FailureCause> {
    let mut all: Vec<FailureCause> = NOW.iter().map(|met| full(&met())).collect();
    all.extend(older().iter().map(full));
    all.sort_by_key(|c| std::cmp::Reverse(c.last_ms));
    all
}

fn full(m: &Met) -> FailureCause {
    let today = m.first == create().first;
    let case = m.tests.first();
    let rerun = match case {
        Some(case) => format!("fastgate run --no-fail-fast {} --case '{case}'", m.target),
        None if m.target == "gate" => "fastgate gate".into(),
        None => format!("fastgate {}", m.target),
    };
    let place = |slot: &&str| CausePlace {
        worktree: tree(m.project, slot),
        last_ms: m.last,
        passed_ms: match m.now {
            CauseState::Failing if today => Some(at(0, "12:40")),
            CauseState::Failing | CauseState::NotRun => None,
            _ => Some(m.last + 1_800_000),
        },
        passed_commit: today.then(|| "4be19c2".into()),
        came_back: u32::from(m.now == CauseState::Sometimes) * 2,
        gone: false,
    };
    FailureCause {
        project: m.project.into(),
        key: key(m),
        target: m.target.into(),
        location: m.location.map(Into::into),
        cause: m.cause.iter().map(|l| (*l).to_owned()).collect(),
        now: m.now,
        first_ms: m.first,
        first_commit: today.then(|| "90ad7f1".into()),
        last_ms: m.last,
        first: Some(super::runs::shown_by(&format!("first of {}", m.run))),
        commands: m.commands,
        last_command: m.run.into(),
        last: Some(super::runs::shown_by(m.run)),
        case_count: m.count,
        cases: m.tests.iter().map(|t| (*t).to_owned()).collect(),
        rerun: Some(rerun),
        log: Some(log_of(m.project, m.run, m.target)),
        places: m.slots.iter().map(place).collect(),
    }
}

/// A made-up key, the same for the same cause.
fn key(m: &Met) -> String {
    let text = m.cause.iter().chain([&m.target]).flat_map(|l| l.bytes());
    let sum = text.fold(7_u64, |sum, b| {
        sum.wrapping_mul(1_099_511_628_211) ^ u64::from(b)
    });
    format!("{sum:016x}")
}
