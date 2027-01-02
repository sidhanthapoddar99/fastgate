//! The kept commands, as the document shows them.

use crate::doc::{
    AllowedThreads, BuildDay, CaseCounts, CausePlace, CauseState, CommandDay, CommandFailure,
    CommandParts, CommandRun, Commands, Cpu, FailureCause, Held, Listed, Part, ReusedPass, Shared,
    ShownBy, Spread, TargetCost, TargetDay, TargetPhases, Writes, added_up,
};
use crate::outcome;
use fastgate_analytics::Reader;
use fastgate_analytics::commands::{self as kept, Measured};
use fastgate_base::time::millis;
use std::collections::BTreeMap;
use std::path::Path;
use std::time::Duration;

/// How many of the newest commands the document lists when no setting says: the default of
/// `[retention] listed-runs`.
pub(crate) const RUNS: usize = 1_000;
/// How many causes the document lists, the ones met last first.
pub const CAUSES: usize = 100;

/// One read of the store.
pub(crate) struct Read {
    /// `None` when an older fastgate wrote the store last, so it may hold commands in a layout
    /// this one reads only after its own first write: unknown, never none.
    pub commands: Option<Shared<Commands>>,
    /// Every disk's kept days, and the day they were read on. `None` before this version's first
    /// command.
    pub disks: Vec<kept::DiskDay>,
    pub disk_last: Vec<kept::Last>,
    pub today: Option<kept::Today>,
}

/// The newest commands of every project: as many as `runs` says, or [`RUNS`] until the setting
/// is read.
pub(crate) fn every_project(runs: crate::gather::Runs) -> Listed {
    let limit = match runs {
        crate::gather::Runs::Setting => RUNS as u64,
        crate::gather::Runs::Exactly(n) => n,
    };
    Listed {
        limit,
        ..Listed::default()
    }
}

/// Reads the kept commands, with the newest of those `listed` names.
pub(crate) fn read(
    reader: &Reader,
    now_ms: u64,
    (listed, keep_days): (&Listed, u32),
) -> fastgate_diag::Result<Read> {
    let listing = kept::Listing {
        project: listed.project.as_deref(),
        without: &listed.without,
        limit: usize::try_from(listed.limit).unwrap_or(usize::MAX),
    };
    let read = kept::read(
        reader,
        i64::try_from(now_ms).unwrap_or(i64::MAX),
        (listing, CAUSES),
    )?;
    let Some(read) = read else {
        return Ok(Read {
            commands: None,
            disks: Vec::new(),
            disk_last: Vec::new(),
            today: None,
        });
    };
    let runs = as_listed(&read.commands);
    let targets: Vec<TargetDay> = read.days.iter().map(target_day).collect();
    Ok(Read {
        commands: Some(Shared::from(Commands {
            runs,
            listed: listed.clone(),
            kept: read.kept,
            ahead: read.ahead,
            oldest_ms: read.oldest_ms,
            keep_days,
            causes: read.causes.iter().map(cause).collect(),
            days: days(&read.command_days),
            written: added_up(&targets),
            targets,
            builds: read.builds.into_iter().map(build_day).collect(),
            recipe_cache: read
                .recipe_cache
                .into_iter()
                .map(|day| crate::doc::RecipeDay {
                    age: day.age,
                    project: day.project,
                    in_ram: day.totals.in_ram,
                    on_disk: day.totals.on_disk,
                    ram_bytes: day.totals.ram_bytes,
                    unknown: day.totals.unknown,
                })
                .collect(),
            read_at_ms: now_ms,
        })),
        disks: read.disks,
        disk_last: read.disk_last,
        today: Some(read.today),
    })
}

/// These commands as a list shows them.
pub(crate) fn as_listed(commands: &[kept::Command]) -> Vec<CommandRun> {
    let mut runs: Vec<CommandRun> = commands.iter().map(run).collect();
    mark_gone(&mut runs);
    runs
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

/// The run that `c` was, before the store has it: what it needed is in its `records`.
pub fn ended(c: &kept::Command, records: &kept::Records) -> CommandRun {
    let graph = kept::Graph::of(records);
    CommandRun {
        graph: Some(super::graph::of(&graph, &c.units)),
        ..run(c)
    }
}

pub(crate) fn run(c: &kept::Command) -> CommandRun {
    CommandRun {
        id: c.id.clone(),
        short_id: c.short_id.clone(),
        project: c.project.clone(),
        worktree: c.worktree.clone(),
        worktree_gone: false,
        command: c.command.clone(),
        result: c.result().into(),
        started_ms: c.started_ms,
        commit: c.commit.clone(),
        filter: c.filter.clone(),
        fastgate: c.fastgate.clone(),
        whole_ms: millis(c.whole),
        parts: part(&c.parts, |p| whole_parts(p, c.whole)),
        wait_reason: c.wait_reason.clone(),
        wait_kind: c.wait_kind.clone(),
        args: c.args.clone(),
        started_by: c.started_by.clone(),
        edited: c.edited.clone(),
        grant_bytes: c.grant_bytes,
        grant_threads: c.grant_threads,
        allowed_threads: allowed(c),
        targets: c.targets.iter().map(|t| target(c, t)).collect(),
        reused: c
            .reused
            .iter()
            .map(|r| ReusedPass {
                target: r.target.clone(),
                origin: r.origin.clone(),
                saved_ms: r.saved.map(millis),
                saved_bytes: r.saved_bytes,
            })
            .collect(),
        failures: c.failures.iter().map(failure).collect(),
        graph: c
            .graph
            .as_ref()
            .map(|graph| super::graph::of(graph, &c.units)),
    }
}

fn allowed(c: &kept::Command) -> Option<AllowedThreads> {
    let (least, most) = c.widths.as_ref()?.least_and_most()?;
    Some(AllowedThreads {
        least,
        most,
        thread_ms: millis(c.thread_time()?),
    })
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

fn target(c: &kept::Command, t: &kept::TargetCost) -> TargetCost {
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
            overlap: c.overlap,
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
        average_bytes: t.average_bytes,
        ram_bytes: t.ram_bytes,
        ram_skipped: t.ram_skipped.clone(),
        log: t.log.clone(),
        why_ran: c.why_ran(t).map(|why| why.in_full()),
        held: Held {
            queued_ms: t.held.queued.map(millis),
            queued_for: t.held.queued_for.clone(),
            room_ms: t.held.room.map(millis),
        },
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
        now: state(&places, seen.status == outcome::NOT_RUN),
        first_ms: seen.first_ms,
        first_commit: seen.first_commit.clone(),
        last_ms: seen.last_ms,
        commands: seen.commands,
        first: seen.first.clone().map(ShownBy::from),
        last_command: seen.last.command.clone(),
        last: Some(ShownBy::from(seen.last.clone())),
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

/// The commands of each day and project, narrowed ones apart, newest day first.
fn days(rows: &[kept::CommandDayRow]) -> Vec<CommandDay> {
    let mut by: BTreeMap<(u32, &str, bool), CommandDay> = BTreeMap::new();
    for row in rows {
        let day = by
            .entry((row.age, &row.project, row.narrowed))
            .or_insert_with(|| CommandDay {
                age: row.age,
                project: row.project.clone(),
                narrowed: row.narrowed,
                passed: 0,
                failed: 0,
                not_run: 0,
                interrupted: 0,
                whole: Spread::default(),
                parts: CommandParts::default(),
                parts_unknown: 0,
            });
        let count = |n: u64| u32::try_from(n).unwrap_or(u32::MAX);
        day.passed = day.passed.saturating_add(count(row.passed));
        day.failed = day.failed.saturating_add(count(row.failed));
        day.not_run = day.not_run.saturating_add(count(row.not_run));
        day.interrupted = day.interrupted.saturating_add(count(row.interrupted));
        day.whole.add(&spread(&row.whole));
        add(&mut day.parts, summed_parts(&row.parts));
        day.parts_unknown = day.parts_unknown.saturating_add(count(row.parts_unknown));
    }
    by.into_values().collect()
}

/// A spread's counts per bucket, each told by the bucket's middle.
fn spread(buckets: &[(i64, u64)]) -> Spread {
    let mut out = Spread::default();
    for &(bucket, n) in buckets {
        let ms = kept::spread::middle_of(bucket).round() as u64;
        out.count_as(ms, n);
    }
    out
}

fn summed_parts(p: &kept::Parts) -> CommandParts {
    CommandParts {
        waited_ms: millis(p.waited),
        ready_ms: millis(p.ready),
        built_ms: millis(p.built),
        tested_ms: millis(p.tested),
        finished_ms: millis(p.finished),
    }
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
        narrowed: d.narrowed,
        runs: d.runs,
        failed: d.failed,
        wall_ms: millis(d.wall),
        reused: d.reused,
        saved_ms: millis(d.saved),
        saved_unknown: d.saved_unknown,
        write_bytes: d.write_bytes,
        write_unknown: d.write_unknown,
        ram_bytes: d.ram_bytes,
        ram_unknown: d.ram_unknown,
        saved_bytes: d.saved_bytes,
        saved_bytes_unknown: d.saved_bytes_unknown,
        cpu_ms: millis(d.cpu),
        cpu_unknown: d.cpu_unknown,
        cpu_wall_ms: Some(millis(d.cpu_wall)),
        phases_wall_ms: (d.phases_unknown > 0).then(|| millis(d.phases_wall)),
        build_ms: millis(d.build),
        test_ms: millis(d.test),
        phases_unknown: d.phases_unknown,
        first_commit: d.first_commit.clone(),
        full: spread(&d.full),
    }
}

fn build_day(d: kept::BuildDay) -> BuildDay {
    BuildDay {
        age: d.age,
        project: d.project,
        ram_skipped: d.skipped,
        builds: d.builds,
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

    /// A day of a million commands in one bucket is one bucket in the document, so the work and
    /// the document grow with the buckets, not the runs.
    #[test]
    fn a_days_times_are_told_per_bucket_not_per_run() {
        let row = kept::CommandDayRow {
            age: 0,
            project: "app".into(),
            narrowed: false,
            passed: 1_000_000,
            failed: 0,
            not_run: 0,
            interrupted: 0,
            parts: kept::Parts::default(),
            parts_unknown: 0,
            whole: vec![(kept::spread::bucket_of(9_000), 1_000_000)],
        };
        let day = &days(&[row])[0];
        assert_eq!(day.whole.buckets().len(), 1);
        assert_eq!(day.whole.count(), 1_000_000);
    }

    #[test]
    fn a_day_tells_its_narrowed_commands_apart_with_each_time_from_its_bucket() {
        let row = |narrowed, passed, whole: Vec<(i64, u64)>| kept::CommandDayRow {
            age: 0,
            project: "app".into(),
            narrowed,
            passed,
            failed: 0,
            not_run: 0,
            interrupted: 1,
            parts: kept::Parts {
                built: Duration::from_secs(4),
                ..kept::Parts::default()
            },
            parts_unknown: 0,
            whole,
        };
        let nine = kept::spread::bucket_of(9_000);
        let read = days(&[
            row(false, 2, vec![(nine, 2)]),
            row(true, 1, vec![(nine, 1)]),
        ]);
        let [full, narrowed] = read.as_slice() else {
            panic!("{read:?}")
        };
        assert_eq!((full.narrowed, narrowed.narrowed), (false, true));
        assert_eq!((full.passed, narrowed.passed, full.interrupted), (2, 1, 1));
        assert_eq!((full.parts.built_ms, full.parts_unknown), (4_000, 0));
        let [b] = full.whole.buckets() else {
            panic!("{:?}", full.whole)
        };
        assert_eq!(b.n, 2);
        assert!(b.ms.abs_diff(9_000) < 90, "{b:?}");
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
}
