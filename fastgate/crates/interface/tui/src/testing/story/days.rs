//! The totals of fourteen days, from two tables that were worked out once so that every sum is
//! exact.

use super::{SECOND, at, project, tree};
use fastgate_status::{CommandDay, CommandParts, Spread, TargetDay};

fn lines(table: &'static str) -> impl Iterator<Item = Vec<&'static str>> {
    let lines = table.lines().filter(|l| !l.starts_with('#'));
    lines.map(|l| l.split(' ').collect())
}

fn number(text: &str) -> u64 {
    text.parse()
        .unwrap_or_else(|_| panic!("{text} is no number"))
}

/// Seconds as milliseconds. `-` for an empty list.
fn times(text: &str) -> Vec<u64> {
    let values = text.split(',').filter(|v| *v != "-");
    values.map(|v| number(v) * SECOND).collect()
}

fn age(text: &str) -> u32 {
    text.parse().expect("days ago")
}

pub(super) fn commands() -> Vec<CommandDay> {
    lines(include_str!("commands.txt"))
        .map(|c| {
            let count = |i: usize| c[i].parse().expect("a count");
            let time = |i: usize| number(c[i]) * SECOND;
            CommandDay {
                age: age(c[0]),
                project: project(c[1]).into(),
                narrowed: false,
                passed: count(2),
                failed: count(3),
                not_run: count(4),
                interrupted: count(5),
                whole: Spread::of(times(c[11])),
                parts: CommandParts {
                    waited_ms: time(6),
                    ready_ms: time(7),
                    built_ms: time(8),
                    tested_ms: time(9),
                    finished_ms: time(10),
                },
                parts_unknown: 0,
            }
        })
        .collect()
}

pub(super) fn targets() -> Vec<TargetDay> {
    lines(include_str!("days.txt"))
        .map(|c| target(&c))
        .collect()
}

fn target(c: &[&str]) -> TargetDay {
    let time = |i: usize| number(c[i]) * SECOND;
    let (age, project) = (age(c[0]), project(c[1]));
    let runs = number(c[5]);
    TargetDay {
        age,
        // The view reads neither.
        day: String::new(),
        project: project.into(),
        kind: c[2].into(),
        target: c[3].into(),
        worktree: tree(project, c[4]),
        narrowed: false,
        runs,
        failed: number(c[6]),
        wall_ms: time(7),
        reused: number(c[8]),
        saved_ms: time(9),
        saved_unknown: 0,
        write_bytes: number(c[10]) * 100_000_000,
        write_unknown: number(c[11]),
        cpu_ms: time(12),
        cpu_unknown: 0,
        // This week's runs recorded it, and the ones of an older fastgate did not.
        cpu_wall_ms: (age < 7).then(|| time(7)),
        build_ms: time(13),
        test_ms: time(14),
        phases_unknown: 0,
        phases_wall_ms: None,
        first_commit: None,
        full: Spread::of(times(c[15])),
    }
}

/// When a day began.
pub(super) fn began(age: u32) -> i64 {
    at(i64::from(age), "00:00")
}
