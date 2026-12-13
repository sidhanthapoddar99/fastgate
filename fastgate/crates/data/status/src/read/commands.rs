//! The kept commands, as the document shows them.

use crate::doc::{
    CaseCounts, CausePlace, CauseState, CommandDay, CommandFailure, CommandParts, CommandRun,
    Commands, Cpu, FailureCause, Part, ReusedPass, RunResult, TargetCost, TargetDay, TargetPhases,
    Writes,
};
use fastgate_analytics::Reader;
use fastgate_analytics::commands::{self as kept, KEEP_DAYS, Measured};
use fastgate_base::time::millis;
use std::collections::BTreeMap;
use std::path::Path;
use std::time::Duration;

/// How many of the newest commands the document lists.
const RUNS: usize = 100;
/// How many causes the document lists, the ones met last first.
pub const CAUSES: usize = 100;
/// A run an older fastgate kept started this long at most before its command's row says, because
/// the two are read from the clock apart.
const SLACK_MS: i64 = 2_000;
const OLDER: &str = "this run was kept by an older fastgate, which did not measure it";

/// One read of the store.
pub(crate) struct Read {
    pub commands: Commands,
    /// Every disk's kept days, and the day they were read on. `None` before this version's first
    /// command.
    pub disks: Vec<kept::DiskDay>,
    pub disk_last: Vec<kept::Last>,
    pub today: Option<kept::Today>,
}

/// Reads the kept commands. `history` gives the runs of fastgate versions that kept no commands.
pub(crate) fn read(
    reader: &Reader,
    now_ms: u64,
    history: &[RunResult],
) -> fastgate_diag::Result<Read> {
    let read = kept::read(
        reader,
        i64::try_from(now_ms).unwrap_or(i64::MAX),
        (RUNS, CAUSES),
    )?;
    let today = read.as_ref().map(|read| read.today.clone());
    let read = read.unwrap_or_default();
    let mut runs: Vec<CommandRun> = read.commands.iter().map(run).collect();
    let older = history.iter().filter(|h| !covered(h, &runs)).map(older);
    let older: Vec<CommandRun> = older.collect();
    runs.extend(older);
    runs.sort_by_key(|run| std::cmp::Reverse(run.started_ms));
    runs.truncate(RUNS);
    mark_gone(&mut runs);
    Ok(Read {
        commands: Commands {
            runs,
            kept: read.kept,
            ahead: read.ahead,
            oldest_ms: read.oldest_ms,
            keep_days: KEEP_DAYS,
            causes: read.causes.iter().map(cause).collect(),
            days: days(&read.wholes),
            targets: read.days.iter().map(target_day).collect(),
            read_at_ms: now_ms,
        },
        disks: read.disks,
        disk_last: read.disk_last,
        today,
    })
}

/// Says of each run whether its worktree is still there, asking the disk once for each folder.
fn mark_gone(runs: &mut [CommandRun]) {
    let mut known: BTreeMap<String, bool> = BTreeMap::new();
    for run in runs {
        run.worktree_gone = *known
            .entry(run.worktree.clone())
            .or_insert_with(|| gone(&run.worktree));
    }
}

/// A folder that cannot be looked at may be there, so only a certain answer counts.
fn gone(worktree: &str) -> bool {
    matches!(Path::new(worktree).try_exists(), Ok(false))
}

/// Whether a kept command is the one that made this run.
fn covered(run: &RunResult, commands: &[CommandRun]) -> bool {
    commands.iter().any(|c| {
        let whole = i64::try_from(c.whole_ms.unwrap_or(0)).unwrap_or(i64::MAX);
        let ended = c.started_ms.saturating_add(whole);
        c.worktree == run.worktree
            && c.fastgate == run.fastgate
            && run.started_ms >= c.started_ms.saturating_sub(SLACK_MS)
            && run.started_ms <= ended.saturating_add(SLACK_MS)
    })
}

/// A run of a version that kept no command: its targets are known, its cost is not.
fn older(run: &RunResult) -> CommandRun {
    let any = |status: &str| run.targets.iter().any(|t| t.status == status);
    let result = match () {
        () if any("failed") => "failed",
        () if any("not_run") => "not_run",
        () => "passed",
    };
    CommandRun {
        id: run.id.clone(),
        project: run.project.clone(),
        worktree: run.worktree.clone(),
        worktree_gone: false,
        command: "run".into(),
        result: result.into(),
        started_ms: run.started_ms,
        commit: run.commit.clone(),
        filter: run.filter.clone(),
        fastgate: run.fastgate.clone(),
        whole_ms: None,
        parts: unknown(OLDER),
        wait_reason: None,
        wait_kind: None,
        args: None,
        edited: None,
        grant_bytes: None,
        targets: run
            .targets
            .iter()
            .map(|t| TargetCost {
                kind: "test".into(),
                target: t.target.clone(),
                status: t.status.clone(),
                start_ms: None,
                end_ms: None,
                wall_ms: t.wall_ms,
                cases: None,
                writes: unknown(OLDER),
                cpu: unknown(OLDER),
                phases: unknown(OLDER),
                placement: None,
                placement_reason: None,
                peak_bytes: t.peak_bytes,
                log: t.log.clone(),
            })
            .collect(),
        reused: Vec::new(),
        failures: run
            .failures
            .iter()
            .map(|f| CommandFailure {
                target: f.target.clone(),
                case_id: Some(f.case_id.clone()),
                status: "failed".into(),
                why: None,
                location: None,
                cause: Vec::new(),
                same_cause: 0,
                same_cases: Vec::new(),
                rerun: None,
                log: None,
            })
            .collect(),
    }
}

fn run(c: &kept::Command) -> CommandRun {
    CommandRun {
        id: c.id.clone(),
        project: c.project.clone(),
        worktree: c.worktree.clone(),
        worktree_gone: false,
        command: c.command.clone(),
        result: result(c.exit).into(),
        started_ms: c.started_ms,
        commit: c.commit.clone(),
        filter: c.filter.clone(),
        fastgate: c.fastgate.clone(),
        whole_ms: Some(millis(c.whole)),
        parts: part(&c.parts, |p| whole_parts(p, c.whole)),
        wait_reason: c.wait_reason.clone(),
        wait_kind: c.wait_kind.clone(),
        args: c.args.clone(),
        edited: c.edited.clone(),
        grant_bytes: c.grant_bytes,
        targets: c.targets.iter().map(target).collect(),
        reused: c
            .reused
            .iter()
            .map(|r| ReusedPass {
                target: r.target.clone(),
                origin: r.origin.clone(),
                saved_ms: r.saved.map(millis),
            })
            .collect(),
        failures: c.failures.iter().map(failure).collect(),
    }
}

fn result(exit: u8) -> &'static str {
    match exit {
        0 => "passed",
        1 => "failed",
        130 => "interrupted",
        _ => "not_run",
    }
}

/// The parts in whole milliseconds that still add up to the whole: each ends where the next
/// begins, so no rounding is lost.
fn whole_parts(p: &kept::Parts, whole: Duration) -> CommandParts {
    let mut at = Duration::ZERO;
    let mut next = |part: Duration| {
        let before = millis(at);
        at += part;
        millis(at.min(whole)).saturating_sub(before)
    };
    CommandParts {
        waited_ms: next(p.waited),
        ready_ms: next(p.ready),
        built_ms: next(p.built),
        tested_ms: next(p.tested),
        finished_ms: next(p.finished),
    }
}

fn target(t: &kept::TargetCost) -> TargetCost {
    TargetCost {
        kind: t.kind.clone(),
        target: t.target.clone(),
        status: t.status.clone(),
        start_ms: t.span.map(|(start, _)| millis(start)),
        end_ms: t.span.map(|(_, end)| millis(end)),
        wall_ms: millis(t.wall),
        cases: t.cases.map(|c| CaseCounts {
            passed: c.passed,
            failed: c.failed,
            skipped: c.skipped,
            not_run: c.not_run,
        }),
        writes: part(&t.writes, |(bytes, source)| Writes {
            bytes: *bytes,
            source: source.clone(),
        }),
        cpu: part(&t.cpu, |busy| Cpu {
            cpu_ms: millis(busy.cpu),
            waiting_ms: busy.waiting.map(millis),
        }),
        phases: part(&t.phases, |p| TargetPhases {
            build_ms: p.build.map(millis),
            test_ms: p.test.map(millis),
            lock_wait_ms: p.lock_wait.map(millis),
        }),
        placement: t.placement.as_ref().map(|(name, _)| name.clone()),
        placement_reason: t.placement.as_ref().and_then(|(_, why)| why.clone()),
        peak_bytes: t.peak_bytes,
        log: t.log.clone(),
    }
}

fn failure(f: &kept::Failed) -> CommandFailure {
    CommandFailure {
        target: f.cause.target.clone(),
        case_id: Some(f.case_id.clone()).filter(|case| !case.is_empty()),
        status: f.status.clone(),
        why: f.why.clone(),
        location: f.cause.location.clone(),
        cause: f.cause.lines.clone(),
        same_cause: f.same_cause,
        same_cases: f.same_cases.clone(),
        rerun: f.rerun.clone(),
        log: f.log.clone(),
    }
}

fn cause(seen: &kept::Seen) -> FailureCause {
    let places: Vec<CausePlace> = seen
        .places
        .iter()
        .map(|place| CausePlace {
            worktree: place.worktree.clone(),
            last_ms: place.last_ms,
            passed_ms: place.passed.as_ref().map(|p| p.at_ms),
            passed_commit: place.passed.as_ref().and_then(|p| p.commit.clone()),
            came_back: place.came_back,
            gone: gone(&place.worktree),
        })
        .collect();
    FailureCause {
        project: seen.project.clone(),
        key: seen.key.clone(),
        target: seen.cause.target.clone(),
        location: seen.cause.location.clone(),
        cause: seen.cause.lines.clone(),
        now: state(&places, seen.status == "not_run"),
        first_ms: seen.first_ms,
        first_commit: seen.first_commit.clone(),
        last_ms: seen.last_ms,
        commands: seen.commands,
        last_command: seen.last_command.clone(),
        case_count: seen.case_count,
        cases: seen.cases.clone(),
        rerun: seen.rerun.clone(),
        log: seen.log.clone(),
        places,
    }
}

/// Where a cause stands in the worktrees that are still there.
fn state(places: &[CausePlace], not_run: bool) -> CauseState {
    let here = || places.iter().filter(|place| !place.gone);
    if here().next().is_none() {
        return CauseState::Gone;
    }
    let fails = |place: &CausePlace| place.passed_ms.is_none_or(|at| at <= place.last_ms);
    match () {
        () if here().any(fails) && not_run => CauseState::NotRun,
        () if here().any(fails) => CauseState::Failing,
        () if places.iter().any(|place| place.came_back > 0) => CauseState::Sometimes,
        () => CauseState::Passes,
    }
}

/// The commands of each day and project, newest day first.
fn days(wholes: &[kept::WholeRow]) -> Vec<CommandDay> {
    let mut by: BTreeMap<(u32, &str), CommandDay> = BTreeMap::new();
    for row in wholes {
        let day = by
            .entry((row.age, &row.project))
            .or_insert_with(|| CommandDay {
                age: row.age,
                project: row.project.clone(),
                passed: 0,
                failed: 0,
                not_run: 0,
                interrupted: 0,
                whole_ms: Vec::new(),
                parts: CommandParts::default(),
                parts_unknown: 0,
            });
        match result(row.exit) {
            "passed" => day.passed += 1,
            "failed" => day.failed += 1,
            "interrupted" => day.interrupted += 1,
            _ => day.not_run += 1,
        }
        if matches!(result(row.exit), "passed" | "failed") {
            day.whole_ms.push(millis(row.whole));
        }
        match &row.parts {
            // The time of a stopped run says nothing of how a run goes.
            _ if result(row.exit) == "interrupted" => {}
            Some(parts) => add(&mut day.parts, whole_parts(parts, row.whole)),
            None => day.parts_unknown += 1,
        }
    }
    by.into_values().collect()
}

fn add(sum: &mut CommandParts, p: CommandParts) {
    sum.waited_ms += p.waited_ms;
    sum.ready_ms += p.ready_ms;
    sum.built_ms += p.built_ms;
    sum.tested_ms += p.tested_ms;
    sum.finished_ms += p.finished_ms;
}

fn target_day(d: &kept::DayRow) -> TargetDay {
    TargetDay {
        age: d.age,
        day: d.day.clone(),
        project: d.project.clone(),
        kind: d.kind.clone(),
        target: d.target.clone(),
        worktree: d.worktree.clone(),
        runs: d.runs,
        failed: d.failed,
        wall_ms: millis(d.wall),
        reused: d.reused,
        saved_ms: millis(d.saved),
        saved_unknown: d.saved_unknown,
        write_bytes: d.write_bytes,
        write_unknown: d.write_unknown,
        cpu_ms: millis(d.cpu),
        cpu_unknown: d.cpu_unknown,
        cpu_wall_ms: d.cpu_wall.map(millis),
        phases_wall_ms: (d.phases_wall.filter(|_| d.phases_unknown > 0)).map(millis),
        build_ms: millis(d.build),
        test_ms: millis(d.test),
        phases_unknown: d.phases_unknown,
        first_commit: d.first_commit.clone(),
        full_ms: d.full.iter().copied().map(millis).collect(),
    }
}

fn part<T, U>(value: &Measured<T>, read: impl FnOnce(&T) -> U) -> Part<U> {
    match value {
        Ok(value) => Part::Read(read(value)),
        Err(why) => unknown(why),
    }
}

fn unknown<T>(why: &str) -> Part<T> {
    Part::Unknown { why: why.into() }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn place(passed: Option<i64>, came_back: u32, gone: bool) -> CausePlace {
        CausePlace {
            worktree: "/w".into(),
            last_ms: 10,
            passed_ms: passed,
            passed_commit: None,
            came_back,
            gone,
        }
    }

    #[test]
    fn a_stopped_run_adds_nothing_to_the_parts_of_its_day() {
        let whole = |exit| kept::WholeRow {
            age: 0,
            project: "app".into(),
            exit,
            whole: Duration::from_secs(9),
            parts: Some(kept::Parts {
                built: Duration::from_secs(4),
                ..kept::Parts::default()
            }),
        };
        let day = &days(&[whole(0), whole(130)])[0];
        assert_eq!((day.passed, day.interrupted), (1, 1));
        assert_eq!(day.whole_ms, [9_000]);
        assert_eq!((day.parts.built_ms, day.parts_unknown), (4_000, 0));
    }

    #[test]
    fn a_cause_fails_while_any_worktree_that_is_still_there_has_not_passed() {
        let state = |places: &[CausePlace]| state(places, false);
        assert_eq!(state(&[place(None, 0, false)]), CauseState::Failing);
        assert_eq!(state(&[place(Some(9), 3, false)]), CauseState::Failing);
        assert_eq!(state(&[place(Some(11), 0, false)]), CauseState::Passes);
        assert_eq!(state(&[place(Some(11), 1, false)]), CauseState::Sometimes);
        assert_eq!(state(&[place(None, 0, true)]), CauseState::Gone);
        let gone_and_passed = [place(None, 0, true), place(Some(11), 0, false)];
        assert_eq!(state(&gone_and_passed), CauseState::Passes);
        assert_eq!(
            super::state(&[place(None, 0, false)], true),
            CauseState::NotRun
        );
    }

    #[test]
    fn parts_in_milliseconds_still_add_up_to_the_whole() {
        let us = Duration::from_micros;
        let parts = kept::Parts {
            waited: us(1_700),
            ready: us(1_700),
            built: us(1_700),
            tested: us(1_700),
            finished: us(1_300),
        };
        let p = whole_parts(&parts, us(8_100));
        let sum = p.waited_ms + p.ready_ms + p.built_ms + p.tested_ms + p.finished_ms;
        assert_eq!(sum, 8);
    }

    #[test]
    fn a_run_no_command_made_is_shown_as_an_older_fastgates() {
        let run = |worktree: &str, started_ms| RunResult {
            id: "r".into(),
            project: "p".into(),
            worktree: worktree.into(),
            started_ms,
            commit: None,
            filter: None,
            fastgate: "0.1.125".into(),
            targets: Vec::new(),
            failures: Vec::new(),
        };
        let mut command = older(&run("/w", 100_000));
        command.whole_ms = Some(60_000);
        let commands = [command];
        assert!(covered(&run("/w", 130_000), &commands));
        assert!(!covered(&run("/other", 130_000), &commands));
        assert!(!covered(&run("/w", 200_000), &commands));
        let other = RunResult {
            fastgate: "0.1.99".into(),
            ..run("/w", 130_000)
        };
        assert!(!covered(&other, &commands), "another version's run");
        let shown = older(&run("/w", 200_000));
        assert_eq!((shown.whole_ms, shown.parts.why()), (None, Some(OLDER)));
    }
}
